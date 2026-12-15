import { Fragment, useCallback, useEffect, useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  CheckCheck,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  FileSearch,
  GitCompare,
  Plug,
  RefreshCw,
  ShieldCheck,
  XCircle,
  Zap,
} from "lucide-react";
import { bomcadApi, formatApiError } from "../../api/client";
import { useQueryErrorToast } from "../../api/useQueryErrorToast";
import { DrawerModal } from "../../components/DrawerModal";
import { RowActionMenu } from "../../components/RowActionMenu";
import { DEMO_PROPOSALS, type DemoProposal } from "../../data/demoWorkspace";
import { isHanaSandboxTenant } from "../../data/hanaSandboxData";
import { formatEnumLabel } from "../../lib/enumLabels";
import { fileToBase64, formatMoney, parseDecimal, todayIsoDate } from "../../lib/format";
import { emitNavHints } from "../../lib/navHints";
import { getProfileConfig } from "../../lib/profiles";
import { useAppState, useCapabilities } from "../../state/AppStateContext";
import type { BomcadArea, EcoRecordDto, StatusTone } from "../../types/domain";

interface PendingReviewViewProps {
  onPendingCountChange?: (count: number) => void;
}

type ProposalLifecycleStatus =
  | "pending_approval"
  | "approved"
  | "executed"
  | "rejected"
  | "blocked";

interface ProposalCheckItem {
  code: string;
  label: string;
  passed: boolean;
  message: string;
}

interface NormalizedProposal {
  id: string;
  area: BomcadArea;
  kind: string;
  title: string;
  summary: string;
  sourceHarness: string;
  createdAt: string;
  checksPassed: number;
  checksTotal: number;
  checks: ProposalCheckItem[];
  verified: boolean;
  impactValue: string;
  status: ProposalLifecycleStatus;
  version: number;
  evidenceDigest: string;
  deepLink: string;
  company?: string;
  plant?: string;
  requiredRoles: string[];
  payload: Record<string, unknown>;
  diffSummary: string;
  rejectionReason?: string;
  approvedBy?: string;
  executedAt?: string;
}

const PREVIEW_PROPOSAL_EXTRAS: Record<
  string,
  {
    checks: ProposalCheckItem[];
    payload: Record<string, unknown>;
    diffSummary: string;
  }
> = {
  "PROP-2026-0184": {
    diffSummary: "Reschedule PO-4418 due date 4 days earlier (+18 pcs PRT-CVR-402) to clear EX-904.",
    checks: [
      { code: "PO_EXISTS", label: "PO Record Found", passed: true, message: "PO-4418 is issued on Vendor V-MIDWEST-SS." },
      { code: "PLANT_SCOPE", label: "Plant Scope", passed: true, message: "Plant US01-01 matches actor scope." },
      { code: "MRP_PEGGING", label: "Supply Pegging Valid", passed: true, message: "Eliminates -3 EA shortage on WO-8821." },
      { code: "VENDOR_ACTIVE", label: "Vendor Approved", passed: true, message: "No active supplier source-list block." },
      { code: "BUDGET_GUARD", label: "Price Unchanged", passed: true, message: "Unit cost $52.10 within 0.0% tolerance." },
    ],
    payload: {
      po_id: "PO-4418",
      vendor_id: "V-MIDWEST-SS",
      plant_id: "US01-01",
      action: "reschedule_in",
      expedite_days: 4,
      lines: [
        { part_id: "PRT-CVR-402", description: "Bearing Seal Cover Plate (304SS)", quantity: "18", unit_cost: "52.10" },
      ],
      total_amount: "937.80",
      currency: "USD",
    },
  },
  "PROP-2026-0185": {
    diffSummary: "Reclassify 11 matched Chase Ink 2050 card charges to GL 5120 Shop Supplies ($2,418.42).",
    checks: [
      { code: "GL_BALANCED", label: "Debits == Credits", passed: true, message: "$2,418.42 Dr == $2,418.42 Cr." },
      { code: "COA_VALID", label: "Active GL Accounts", passed: true, message: "GL 5120 and GL 2050 exist and are active." },
      { code: "RECEIPT_MATCH", label: "Receipt Evidence", passed: true, message: "11/11 card lines have SHA-256 receipt attachments." },
      { code: "PERIOD_OPEN", label: "Open Fiscal Period", passed: true, message: "2026-05 is open for posting." },
    ],
    payload: {
      op: "books.journal.post",
      date: "2026-05-14",
      currency: "USD",
      lines: [
        { account: "5120", debit: "1684.20", credit: "0.00", memo: "McMaster-Carr shop tooling & fasteners (7 receipts)" },
        { account: "5120", debit: "734.22", credit: "0.00", memo: "Grainger coolant & abrasive consumables (4 receipts)" },
        { account: "2050", debit: "0.00", credit: "2418.42", memo: "Chase Ink Business Card settlement clearing" },
      ],
    },
  },
  "PROP-2026-0186": {
    diffSummary: "Bump PRT-SHF-405 Rev D -> Rev E (+0.08 mm shoulder clearance) and release rework traveler on 4 WIP units.",
    checks: [
      { code: "CAD_DIFF_VERIFIED", label: "3D Geometry Delta", passed: true, message: "Removed volume 412 mm³; interference resolved (+0.04 mm net gap)." },
      { code: "WIP_REWORKABLE", label: "Subtractive Rework Check", passed: true, message: "Material removal only; 4/4 WIP units reworkable at Op 20." },
      { code: "BOM_CONSISTENT", label: "BOM Integrity", passed: true, message: "Parent assembly references updated cleanly." },
      { code: "NC_DIGEST_FLAG", label: "Stale NC Program Flag", passed: true, message: "O04010 flagged for CAM repost on Rev E." },
      { code: "COST_ESTIMATE", label: "Rework Cost Bound", passed: true, message: "Estimated rework delta $475.00." },
      { code: "SERIAL_TRACE", label: "Serial Traceability", passed: true, message: "Lot HT-174PH-2091 serials SN-405-001..004 tracked." },
    ],
    payload: {
      eco_id: "ECO-2026-09",
      part_id: "PRT-SHF-405",
      from_rev: "D",
      to_rev: "E",
      process_kind: "subtractive_cnc",
      rework_cost: "475.00",
      serial_start: "SN-405-001",
      serial_end: "SN-405-004",
    },
  },
  "PROP-2026-0187": {
    diffSummary: "Blocked: cannot release Certificate of Conformance without recorded physical QA measurements.",
    checks: [
      { code: "LOT_FOUND", label: "Heat Lot Present", passed: true, message: "Lot HT-174PH-2091 matched to WO-8824." },
      { code: "MTR_ATTACHED", label: "Mill Test Report", passed: true, message: "MTR-2026-508 verified on file." },
      { code: "COC_EVIDENCE_MISSING", label: "Physical QA Inspections", passed: false, message: "0 physical CMM/QA inspections recorded on WO-8824 (inspection required before release)." },
    ],
    payload: {
      shipment_id: "SHP-902",
      work_order_id: "WO-8824",
      lot_id: "HT-174PH-2091",
      recorded_inspections: 0,
      block_code: "COC_EVIDENCE_MISSING",
    },
  },
};

function demoToNormalized(p: DemoProposal): NormalizedProposal {
  const extra = PREVIEW_PROPOSAL_EXTRAS[p.id];
  const status: ProposalLifecycleStatus =
    p.status === "blocked"
      ? "blocked"
      : p.status === "approved"
        ? "approved"
        : "pending_approval";
  const checks =
    extra?.checks ??
    Array.from({ length: Math.max(1, p.checksTotal) }, (_, idx) => ({
      code: `CHECK_${idx + 1}`,
      label: `Verification Check ${idx + 1}`,
      passed: idx < p.checksPassed,
      message: idx < p.checksPassed ? "Passed automated verification." : "Failed automated verification.",
    }));

  return {
    id: p.id,
    area: p.area,
    kind: p.kind,
    title: p.title,
    summary: p.summary,
    sourceHarness: p.sourceHarness,
    createdAt: p.createdAt,
    checksPassed: p.checksPassed,
    checksTotal: Math.max(p.checksTotal, checks.length),
    checks,
    verified: status === "pending_approval" && p.checksPassed === p.checksTotal,
    impactValue: p.impactValue,
    status,
    version: p.version,
    evidenceDigest: p.evidenceDigest,
    deepLink: p.deepLink,
    requiredRoles: ["Admin", "Accountant", "Buyer"],
    payload: extra?.payload ?? {},
    diffSummary: extra?.diffSummary ?? p.summary,
  };
}

const BOILERPLATE_CHECK_CODES = new Set([
  "title_non_empty",
  "company_plant_scope",
  "area_kind_alignment",
]);

function humanizeCheckCode(raw: string): string {
  return raw
    .replace(/[_-]+/g, " ")
    .trim()
    .replace(/\b\w/g, (ch) => ch.toUpperCase());
}

function isSyntheticCheckCode(code: string): boolean {
  return /^CHK-\d+$/i.test(code.trim());
}

function sumPayloadLinesImpact(payload: Record<string, unknown>): number | null {
  if (!Array.isArray(payload.lines) || payload.lines.length === 0) return null;
  const lines = payload.lines as Array<Record<string, unknown>>;
  let debitSum = 0;
  let creditSum = 0;
  let hasGl = false;
  let lineTotalSum = 0;
  let hasDoc = false;
  for (const line of lines) {
    if ("debit" in line || "credit" in line) {
      hasGl = true;
      debitSum += Math.abs(parseDecimal(line.debit as string | number));
      creditSum += Math.abs(parseDecimal(line.credit as string | number));
    } else if ("line_total" in line || "total" in line || "amount" in line) {
      hasDoc = true;
      lineTotalSum += Math.abs(
        parseDecimal((line.line_total ?? line.total ?? line.amount) as string | number),
      );
    } else if (("quantity" in line || "qty" in line) && ("unit_cost" in line || "unit_price" in line)) {
      hasDoc = true;
      const qty = Math.abs(parseDecimal((line.quantity ?? line.qty) as string | number));
      const unit = Math.abs(parseDecimal((line.unit_cost ?? line.unit_price) as string | number));
      lineTotalSum += qty * unit;
    }
  }
  if (hasGl) {
    const val = Math.max(debitSum, creditSum);
    return val > 0 ? val : null;
  }
  if (hasDoc && lineTotalSum > 0) return lineTotalSum;
  return null;
}

function normalizeLiveProposal(raw: Record<string, unknown>, tenant: string): NormalizedProposal {
  const id = String(raw.id ?? "PROP-UNKNOWN");
  const areaRaw = String(raw.area ?? "operations").toLowerCase();
  const area: BomcadArea =
    areaRaw === "engineering" ? "engineering" : areaRaw === "books" ? "books" : "operations";

  const verification = raw.verification as
    | {
        passed?: boolean;
        checks?: Array<Record<string, unknown>>;
        digest?: string;
        summary?: string;
        diff_summary?: string;
        evidence?: Record<string, unknown>;
      }
    | undefined;

  const rawChecks = Array.isArray(verification?.checks) ? verification.checks : [];
  const checks: ProposalCheckItem[] = [];
  for (const c of rawChecks) {
    const passed =
      c.passed === true ||
      String(c.status ?? "").toLowerCase() === "pass" ||
      String(c.status ?? "").toLowerCase() === "passed";
    const rawCode = String(c.code ?? c.id ?? c.check ?? "").trim();
    const rawName = String(c.label ?? c.name ?? "").trim();
    const codeKey = rawCode.toLowerCase();
    const nameKey = rawName.toLowerCase();
    if (
      passed &&
      (BOILERPLATE_CHECK_CODES.has(codeKey) || BOILERPLATE_CHECK_CODES.has(nameKey))
    ) {
      continue;
    }
    const cleanCode = rawCode && !isSyntheticCheckCode(rawCode) ? rawCode : "";
    const label = rawName || (cleanCode ? humanizeCheckCode(cleanCode) : "Verification Check");
    const message = String(c.message ?? c.detail ?? c.reason ?? (passed ? "Verified" : "Failed check"));
    checks.push({ code: cleanCode, label, passed, message });
  }

  const checksTotal = checks.length > 0 ? checks.length : verification ? 1 : 0;
  const checksPassed =
    checks.length > 0
      ? checks.filter((c) => c.passed).length
      : verification?.passed
        ? 1
        : 0;

  const rawStatus = String(raw.status ?? "pending_approval").toLowerCase();
  const verificationPassed =
    verification?.passed !== false && (checks.length === 0 || checksPassed === checks.length);

  let status: ProposalLifecycleStatus = "pending_approval";
  if (rawStatus === "executed") {
    status = "executed";
  } else if (rawStatus === "rejected") {
    status = "rejected";
  } else if (rawStatus === "approved") {
    status = "approved";
  } else if (!verificationPassed || rawStatus === "blocked") {
    status = "blocked";
  } else {
    status = "pending_approval";
  }

  const verified =
    rawStatus === "verified" ||
    (status === "pending_approval" && verificationPassed);

  const deepLinkObj = raw.deep_link as
    | string
    | { direct_uri?: string; web_path?: string; uri?: string }
    | undefined;
  const deepLink =
    typeof deepLinkObj === "string"
      ? deepLinkObj
      : deepLinkObj?.direct_uri ??
        deepLinkObj?.web_path ??
        deepLinkObj?.uri ??
        `bomcad://${tenant}/operations/review/${id}`;

  const payload =
    raw.payload && typeof raw.payload === "object" && !Array.isArray(raw.payload)
      ? (raw.payload as Record<string, unknown>)
      : {};
  const evidence =
    verification?.evidence &&
    typeof verification.evidence === "object" &&
    !Array.isArray(verification.evidence)
      ? verification.evidence
      : undefined;

  const linesImpact = sumPayloadLinesImpact(payload);
  const rawImpact =
    evidence?.computed_total ??
    evidence?.total_debit ??
    evidence?.total_abs_amount ??
    evidence?.total_amount ??
    evidence?.amount ??
    payload.impact_value ??
    payload.total_amount ??
    payload.amount ??
    payload.total ??
    linesImpact ??
    raw.impact_value;
  const impactCurrency = String(evidence?.currency ?? payload.currency ?? raw.currency ?? "USD");
  const rawQty = evidence?.quantity ?? payload.quantity ?? payload.qty;
  const rawQtyUnit = String(evidence?.uom ?? payload.uom ?? payload.unit ?? "").trim();

  let impactValue: string;
  if (rawImpact !== undefined && rawImpact !== null && String(rawImpact).trim() !== "") {
    const cleaned = String(rawImpact).replace(/,/g, "");
    impactValue = Number.isFinite(Number(cleaned))
      ? formatMoney(cleaned, impactCurrency)
      : String(rawImpact);
  } else if (rawQty !== undefined && rawQty !== null && String(rawQty).trim() !== "") {
    impactValue = `${String(rawQty)}${rawQtyUnit ? ` ${rawQtyUnit}` : " qty"}`;
  } else {
    impactValue = String(raw.company ?? "—");
  }

  const diffSummary = String(
    raw.diff_summary ??
      verification?.diff_summary ??
      verification?.summary ??
      raw.summary ??
      "",
  );

  const requiredRoles = Array.isArray(raw.required_roles)
    ? raw.required_roles.map((r) => String(r))
    : [];

  const decidedByRaw = raw.decided_by ?? raw.approved_by;
  const decisionNoteRaw = raw.decision_note ?? raw.rejection_reason;

  return {
    id,
    area,
    kind: String(raw.kind ?? "proposal"),
    title: String(raw.title ?? id),
    summary: String(raw.summary ?? ""),
    sourceHarness: String(raw.proposed_by ?? raw.source ?? "Automated Check"),
    createdAt: String(raw.proposed_at ?? raw.created_at ?? ""),
    checksPassed,
    checksTotal: Math.max(checksTotal, checksPassed),
    checks,
    verified,
    impactValue,
    status,
    version: Number(raw.version ?? 1),
    evidenceDigest: String(verification?.digest ?? raw.evidence_digest ?? id),
    deepLink,
    company: raw.company ? String(raw.company) : undefined,
    plant: raw.plant ? String(raw.plant) : undefined,
    requiredRoles,
    payload,
    diffSummary,
    rejectionReason: decisionNoteRaw ? String(decisionNoteRaw) : undefined,
    approvedBy: decidedByRaw ? String(decidedByRaw) : undefined,
    executedAt: raw.executed_at ? String(raw.executed_at) : undefined,
  };
}

function statusMeta(p: NormalizedProposal): { label: string; tone: StatusTone; badgeClass: string } {
  switch (p.status) {
    case "executed":
      return { label: "Executed", tone: "green", badgeClass: "badge-green" };
    case "approved":
      return {
        label: "Approved — Ready to Execute",
        tone: "amber",
        badgeClass: "badge-amber",
      };
    case "rejected":
      return { label: "Rejected", tone: "neutral", badgeClass: "badge-neutral" };
    case "blocked":
      return { label: "Blocked", tone: "red", badgeClass: "badge-red" };
    case "pending_approval":
    default:
      return p.verified
        ? { label: "Verified", tone: "teal", badgeClass: "badge-teal" }
        : { label: "Pending", tone: "amber", badgeClass: "badge-amber" };
  }
}

function renderPayloadPreview(p: NormalizedProposal) {
  const payload = p.payload ?? {};
  const lines = Array.isArray(payload.lines)
    ? (payload.lines as Array<Record<string, unknown>>)
    : [];
  const isGlLines =
    lines.length > 0 &&
    lines.some((l) => "account" in l || "account_code" in l || "debit" in l || "credit" in l);
  const isDocLines =
    lines.length > 0 &&
    !isGlLines &&
    lines.some((l) => "part_id" in l || "item_id" in l || "quantity" in l || "unit_cost" in l || "description" in l);

  const scalarEntries = Object.entries(payload).filter(
    ([k, v]) =>
      k !== "lines" &&
      v !== null &&
      v !== undefined &&
      (typeof v === "string" || typeof v === "number" || typeof v === "boolean") &&
      String(v).trim().length > 0,
  );

  const glTotalDr = isGlLines
    ? lines.reduce((sum, l) => sum + parseDecimal(l.debit as string | number), 0)
    : 0;
  const glTotalCr = isGlLines
    ? lines.reduce((sum, l) => sum + parseDecimal(l.credit as string | number), 0)
    : 0;
  const ccy = String(payload.currency ?? "USD");

  return (
    <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
      {p.diffSummary && (
        <div className="banner banner-info" style={{ fontSize: "var(--text-xs)" }}>
          <strong>Impact Summary:</strong>&nbsp;{p.diffSummary}
        </div>
      )}

      {p.status === "rejected" && (p.rejectionReason || p.approvedBy) && (
        <div className="banner banner-error" style={{ fontSize: "var(--text-xs)" }}>
          <strong>
            Rejected{p.approvedBy ? ` by ${p.approvedBy}` : ""}
            {p.rejectionReason ? ":" : ""}
          </strong>
          {p.rejectionReason ? <>&nbsp;{p.rejectionReason}</> : null}
        </div>
      )}

      {(p.status === "approved" || p.status === "executed") && (p.approvedBy || p.executedAt || p.rejectionReason) && (
        <div className="banner banner-ok" style={{ fontSize: "var(--text-xs)" }}>
          <strong>
            {p.status === "executed" ? "Approved & Executed" : "Approved"}
            {p.approvedBy ? ` by ${p.approvedBy}` : ""}
          </strong>
          {p.executedAt ? <>&nbsp;· {p.executedAt}</> : null}
          {p.rejectionReason ? <>&nbsp;— {p.rejectionReason}</> : null}
        </div>
      )}

      {/* Pre-Flight Verification Checks */}
      <div>
        <div
          style={{
            fontSize: "var(--text-xs)",
            fontWeight: 700,
            textTransform: "uppercase",
            letterSpacing: "0.04em",
            color: "var(--text-muted)",
            marginBottom: 6,
          }}
        >
          Pre-Flight Verification Checks ({p.checksPassed}/{p.checksTotal})
        </div>
        {p.checks.length === 0 ? (
          <div style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
            All automated validation checks passed.
          </div>
        ) : (
          <div style={{ display: "flex", flexDirection: "column", gap: 4 }}>
            {p.checks.map((chk, idx) => (
              <div
                key={`${chk.code || chk.label}-${idx}`}
                style={{
                  display: "flex",
                  alignItems: "center",
                  justifyContent: "space-between",
                  gap: 8,
                  padding: "5px 8px",
                  borderRadius: "var(--radius-sm)",
                  border: "1px solid var(--border-hairline)",
                  background: "var(--bg-card)",
                  fontSize: "var(--text-xs)",
                }}
              >
                <div style={{ display: "flex", alignItems: "center", gap: 6, minWidth: 0, flexWrap: "wrap" }}>
                  <span className={`badge mono ${chk.passed ? "badge-green" : "badge-red"}`}>
                    {chk.passed ? "PASS" : "FAIL"}
                  </span>
                  <span style={{ fontWeight: 650 }}>{chk.label}</span>
                  {chk.code &&
                    chk.code.toLowerCase() !== chk.label.toLowerCase() &&
                    !isSyntheticCheckCode(chk.code) && (
                      <span className="mono" style={{ fontSize: 10, color: "var(--text-muted)" }}>
                        {chk.code}
                      </span>
                    )}
                  {chk.message && chk.message !== chk.label && (
                    <span style={{ color: "var(--text-secondary)" }}>{chk.message}</span>
                  )}
                </div>
              </div>
            ))}
          </div>
        )}
      </div>

      {/* Structured GL Journal Lines Diff */}
      {isGlLines && (
        <div>
          <div
            style={{
              fontSize: "var(--text-xs)",
              fontWeight: 700,
              textTransform: "uppercase",
              letterSpacing: "0.04em",
              color: "var(--text-muted)",
              marginBottom: 6,
            }}
          >
            Proposed General Ledger Journal Impact ({ccy})
          </div>
          <div className="table-wrap">
            <table className="data-table">
              <thead>
                <tr>
                  <th>GL Account</th>
                  <th>Memo</th>
                  <th className="align-right">Debit</th>
                  <th className="align-right">Credit</th>
                </tr>
              </thead>
              <tbody>
                {lines.map((line, i) => (
                  <tr key={i}>
                    <td className="mono" style={{ fontWeight: 650 }}>
                      {String(line.account ?? line.account_code ?? "—")}
                    </td>
                    <td>{String(line.memo ?? line.description ?? "")}</td>
                    <td className="align-right money">
                      {parseDecimal(line.debit as string | number) > 0
                        ? formatMoney(line.debit as string | number, ccy)
                        : "—"}
                    </td>
                    <td className="align-right money">
                      {parseDecimal(line.credit as string | number) > 0
                        ? formatMoney(line.credit as string | number, ccy)
                        : "—"}
                    </td>
                  </tr>
                ))}
                <tr className="stmt-subtotal-row">
                  <td colSpan={2}>Journal Totals</td>
                  <td className="align-right money">{formatMoney(glTotalDr, ccy)}</td>
                  <td className="align-right money">{formatMoney(glTotalCr, ccy)}</td>
                </tr>
              </tbody>
            </table>
          </div>
        </div>
      )}

      {/* Structured Operational / Document Line Items */}
      {isDocLines && (
        <div>
          <div
            style={{
              fontSize: "var(--text-xs)",
              fontWeight: 700,
              textTransform: "uppercase",
              letterSpacing: "0.04em",
              color: "var(--text-muted)",
              marginBottom: 6,
            }}
          >
            Proposed Order / Stock Line Items
          </div>
          <div className="table-wrap">
            <table className="data-table">
              <thead>
                <tr>
                  <th>Part / Item</th>
                  <th>Description</th>
                  <th className="align-right">Qty</th>
                  <th className="align-right">Unit Cost</th>
                </tr>
              </thead>
              <tbody>
                {lines.map((line, i) => (
                  <tr key={i}>
                    <td className="mono" style={{ fontWeight: 650 }}>
                      {String(line.part_id ?? line.item_id ?? `Line ${i + 1}`)}
                    </td>
                    <td>{String(line.description ?? "")}</td>
                    <td className="align-right mono num">{String(line.quantity ?? line.qty ?? "—")}</td>
                    <td className="align-right money">
                      {line.unit_cost !== undefined
                        ? formatMoney(line.unit_cost as string | number, ccy)
                        : "—"}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </div>
      )}

      {/* Key Scalar Payload Properties */}
      {scalarEntries.length > 0 && (
        <div
          style={{
            display: "grid",
            gridTemplateColumns: "repeat(auto-fill, minmax(180px, 1fr))",
            gap: 6,
          }}
        >
          {scalarEntries.map(([k, v]) => (
            <div
              key={k}
              style={{
                padding: "6px 8px",
                borderRadius: "var(--radius-sm)",
                border: "1px solid var(--border-hairline)",
                background: "var(--bg-card)",
              }}
            >
              <div style={{ fontSize: 10, color: "var(--text-muted)", textTransform: "uppercase" }}>
                {k}
              </div>
              <div className="mono" style={{ fontSize: "var(--text-xs)", fontWeight: 600, wordBreak: "break-word" }}>
                {String(v)}
              </div>
            </div>
          ))}
        </div>
      )}

      <details style={{ fontSize: "var(--text-xs)" }}>
        <summary style={{ cursor: "pointer", color: "var(--text-secondary)", fontWeight: 600 }}>
          Raw Proposal Payload (JSON)
        </summary>
        <pre
          className="mono"
          style={{
            marginTop: 6,
            padding: 10,
            borderRadius: "var(--radius-sm)",
            background: "var(--bg-elevated)",
            border: "1px solid var(--border-hairline)",
            overflowX: "auto",
            maxHeight: 220,
            fontSize: 11,
          }}
        >
          {JSON.stringify(payload, null, 2)}
        </pre>
      </details>
    </div>
  );
}

function normalizeProposalRoleKey(raw: string): string {
  return raw
    .trim()
    .replace(/([a-z0-9])([A-Z])/g, "$1_$2")
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "_")
    .replace(/^_+|_+$/g, "");
}

export function PendingReviewView({ onPendingCountChange }: PendingReviewViewProps) {
  const {
    activeTenant,
    activeTenantObj,
    activeRoles,
    hanaMeta,
    isLiveServerConnected,
    liveAuthenticated,
    navigate,
    setAgentConnectOpen,
    focusedProposalId,
    setFocusedProposalId,
    inspect,
    pushToast,
    reportApiError,
  } = useAppState();
  const caps = useCapabilities();
  const queryClient = useQueryClient();
  const activeCompany = activeTenantObj?.companies?.[0];
  const profileConfig = getProfileConfig(activeTenantObj?.business_profile, {
    isLive: isLiveServerConnected,
    hasHanaSandbox: hanaMeta.active,
    isOfflineHanaTenant: isHanaSandboxTenant(activeTenant),
  });
  const showHanaTabs = profileConfig.showHanaTabs;
  const auditAnalyzerLabel = showHanaTabs ? "SAP Shadow Audit" : "Data Audit";

  const normalizedUserRoles = useMemo(
    () => activeRoles.map(normalizeProposalRoleKey).filter(Boolean),
    [activeRoles],
  );
  const isAuditor =
    !caps.is_admin &&
    ((normalizedUserRoles.length > 0 && normalizedUserRoles.every((r) => r === "auditor")) ||
      (!caps.is_agent && !caps.can_write_draft));
  const explicitSimulationCap = (caps as { can_run_simulation?: boolean }).can_run_simulation;
  const hasSimulationCapability =
    typeof explicitSimulationCap === "boolean"
      ? explicitSimulationCap
      : caps.is_admin ||
        caps.can_edit_planning_params ||
        caps.can_manage_procurement ||
        caps.can_edit_engineering_master ||
        caps.can_create_requisition ||
        normalizedUserRoles.some(
          (r) => r === "admin" || r === "planner" || r === "buyer" || r === "engineer",
        );
  const canRunSimulationAnalyzers =
    hasSimulationCapability && caps.can_write_draft && !isAuditor;
  const hasInvoiceMatchCapability =
    caps.can_post_journal ||
    caps.can_manage_finance_master ||
    caps.can_manage_procurement ||
    caps.is_admin;
  const canRunInvoiceMatchStaging =
    hasInvoiceMatchCapability && caps.can_write_draft && !isAuditor && !caps.is_agent;

  const proposalDecisionAccess = useCallback(
    (p: NormalizedProposal): { allowed: boolean; reason?: string } => {
      if (caps.is_agent) {
        return { allowed: false, reason: "Human reviewer required" };
      }
      if (isAuditor) {
        return { allowed: false, reason: "Read-only Auditor" };
      }
      if (caps.is_admin || normalizedUserRoles.includes("admin")) {
        return { allowed: true };
      }
      if (!caps.can_write_draft) {
        return { allowed: false, reason: "Write-capable role required" };
      }
      const reqRoles = (p.requiredRoles ?? []).map(normalizeProposalRoleKey).filter(Boolean);
      if (reqRoles.length === 0) {
        return { allowed: true };
      }
      const hasExplicitRoles = normalizedUserRoles.length > 0;
      const matchesRole = reqRoles.some((req) => {
        if (normalizedUserRoles.includes(req)) return true;
        if (hasExplicitRoles) return false;
        if (req === "accountant") return caps.can_post_journal || caps.can_manage_finance_master;
        if (req === "engineer") return caps.can_approve_eco || caps.can_edit_engineering_master;
        if (req === "buyer") return caps.can_approve_po || caps.can_manage_procurement;
        if (req === "planner") return caps.can_edit_planning_params || caps.can_release_production;
        if (req === "quality_inspector") return caps.can_manage_quality;
        if (req === "warehouse_operator") return caps.can_post_stock;
        if (req === "shop_floor_operator") return caps.can_release_production && caps.can_post_stock;
        if (req === "sales_rep") return caps.can_write_sales;
        return false;
      });
      if (matchesRole) {
        return { allowed: true };
      }
      const formatted = reqRoles.map((r) => formatEnumLabel(r)).join(" or ");
      return { allowed: false, reason: `Requires ${formatted}` };
    },
    [caps, isAuditor, normalizedUserRoles],
  );

  const [previewProposals, setPreviewProposals] = useState<NormalizedProposal[]>(() =>
    DEMO_PROPOSALS.map(demoToNormalized),
  );
  const [areaFilter, setAreaFilter] = useState<"all" | "engineering" | "operations" | "books">("all");
  const [statusFilter, setStatusFilter] = useState<
    "all" | "pending_approval" | "approved" | "executed" | "rejected"
  >("all");
  const [selectedIds, setSelectedIds] = useState<Set<string>>(
    () =>
      new Set(
        DEMO_PROPOSALS.map(demoToNormalized)
          .filter((p) => p.status === "pending_approval" && p.verified)
          .map((p) => p.id),
      ),
  );
  const [focusedId, setFocusedId] = useState<string>(DEMO_PROPOSALS[0]?.id ?? "");
  const [expandedIds, setExpandedIds] = useState<Set<string>>(new Set());
  const [busy, setBusy] = useState(false);
  const [rowBusyId, setRowBusyId] = useState<string | null>(null);

  // Reject reason modal state
  const [rejectTarget, setRejectTarget] = useState<NormalizedProposal | null>(null);
  const [rejectReason, setRejectReason] = useState("");

  // Analyzer toolbar and invoice-match drawer state
  const [runningAnalyzer, setRunningAnalyzer] = useState<string | null>(null);
  const [analyzerBanner, setAnalyzerBanner] = useState<{
    tone: "ok" | "info" | "warn";
    text: string;
  } | null>(null);
  const [invoiceMatchOpen, setInvoiceMatchOpen] = useState(false);
  const [invFormat, setInvFormat] = useState<"auto" | "xrechnung" | "cfdi" | "x12_810" | "idoc_invoic02">("auto");
  const [invPoHint, setInvPoHint] = useState("");
  const [invPayloadText, setInvPayloadText] = useState("");
  const [invFileMeta, setInvFileMeta] = useState<{
    filename: string;
    mimeType: string;
    contentBase64?: string;
  } | null>(null);
  const [invStageProposals, setInvStageProposals] = useState(true);

  const proposalsQuery = useQuery({
    queryKey: ["proposals", activeTenant],
    queryFn: () => bomcadApi.listProposals(activeTenant),
    enabled: liveAuthenticated,
    retry: false,
  });

  const pendingEcosQuery = useQuery({
    queryKey: ["pending-review-ecos", activeTenant, activeCompany],
    queryFn: () => bomcadApi.listEcos(activeTenant, { company: activeCompany, status: "in_review" }),
    enabled: liveAuthenticated && Boolean(activeTenant),
    staleTime: 20_000,
    retry: false,
  });
  const pendingEcos = useMemo<EcoRecordDto[]>(() => {
    if (!liveAuthenticated) return [];
    const list = Array.isArray(pendingEcosQuery.data?.ecos) ? pendingEcosQuery.data.ecos : [];
    return list.filter((eco) => {
      const st = String(eco.status ?? "").trim().toLowerCase();
      return st === "in_review" || st === "pending_review" || st === "pending_approval";
    });
  }, [liveAuthenticated, pendingEcosQuery.data]);
  const showPendingEcosSection =
    pendingEcos.length > 0 &&
    (areaFilter === "all" || areaFilter === "engineering") &&
    (statusFilter === "all" || statusFilter === "pending_approval");
  const openEcoSignoff = (ecoId: string) => {
    emitNavHints({ "bomcad.eco.tab": "queue", "bomcad.eco.focusEcoId": ecoId });
    navigate("eng.eco");
  };

  useQueryErrorToast("Approvals queue", proposalsQuery.error, liveAuthenticated);

  const liveProposals = useMemo<NormalizedProposal[] | null>(() => {
    if (!liveAuthenticated || !proposalsQuery.data) return null;
    const rawList = Array.isArray(proposalsQuery.data.proposals)
      ? proposalsQuery.data.proposals
      : [];
    return rawList.map((r) => normalizeLiveProposal(r, activeTenant));
  }, [liveAuthenticated, proposalsQuery.data, activeTenant]);

  const proposals = liveProposals ?? (isLiveServerConnected ? [] : previewProposals);

  useEffect(() => {
    if (liveProposals) {
      setSelectedIds(
        new Set(
          liveProposals
            .filter(
              (p) =>
                p.status === "pending_approval" &&
                p.verified &&
                proposalDecisionAccess(p).allowed,
            )
            .map((p) => p.id),
        ),
      );
      if (liveProposals[0] && !liveProposals.some((p) => p.id === focusedId)) {
        setFocusedId(liveProposals[0].id);
      }
    }
  }, [liveProposals, proposalDecisionAccess]);

  useEffect(() => {
    onPendingCountChange?.(
      proposals.filter((x) => x.status === "pending_approval" && x.verified).length,
    );
  }, [proposals, onPendingCountChange]);

  const visible = useMemo(
    () =>
      proposals.filter((p) => {
        if (areaFilter !== "all" && p.area !== areaFilter) return false;
        if (statusFilter === "all") return true;
        return p.status === statusFilter;
      }),
    [proposals, areaFilter, statusFilter],
  );

  const approvableSelected = visible.filter(
    (p) =>
      p.status === "pending_approval" &&
      p.verified &&
      proposalDecisionAccess(p).allowed &&
      selectedIds.has(p.id),
  );

  const statusCounts = useMemo(
    () => ({
      pending: proposals.filter((p) => p.status === "pending_approval").length,
      approved: proposals.filter((p) => p.status === "approved").length,
      executed: proposals.filter((p) => p.status === "executed").length,
      rejected: proposals.filter((p) => p.status === "rejected").length,
    }),
    [proposals],
  );

  const invalidateAfterProposalMutation = async () => {
    await Promise.all([
      queryClient.invalidateQueries({ queryKey: ["proposals", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["proposals-badge", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["overview", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["shell-overview", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["statements", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["trial-balance", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["dimension-pnl", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["mrp-md04", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["mrp-md07", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["ledger-stock", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["master", activeTenant] }),
    ]);
  };

  const selectProposal = (p: NormalizedProposal) => {
    setFocusedId(p.id);
    const meta = statusMeta(p);
    inspect({
      id: p.id,
      kind: `Proposal · ${formatEnumLabel(p.kind)}`,
      area: p.area,
      title: p.title,
      status: {
        label: meta.label,
        tone: meta.tone,
      },
      deepLink: p.deepLink,
      version: p.version,
      updatedAt: p.createdAt,
      sections: [
        {
          title: "Verification & Audit",
          items: [
            { label: "Submitted By", value: p.sourceHarness, mono: true },
            {
              label: "Checks Passed",
              value: `${p.checksPassed} / ${p.checksTotal}`,
              mono: true,
              tone: p.checksPassed === p.checksTotal ? "green" : "red",
            },
            { label: "Impact", value: p.impactValue, mono: true },
            ...(p.requiredRoles.length > 0
              ? [
                  {
                    label: "Required Roles",
                    value: p.requiredRoles
                      .map((r) => formatEnumLabel(normalizeProposalRoleKey(r)))
                      .join(", "),
                  },
                ]
              : []),
            { label: "Evidence SHA", value: p.evidenceDigest, mono: true },
            ...(p.approvedBy
              ? [
                  {
                    label: p.status === "rejected" ? "Rejected By" : "Approved By",
                    value: p.approvedBy,
                    mono: true,
                  },
                ]
              : []),
            ...(p.executedAt ? [{ label: "Executed At", value: p.executedAt, mono: true }] : []),
            ...(p.rejectionReason
              ? [
                  {
                    label: p.status === "rejected" ? "Rejection Reason" : "Decision Note",
                    value: p.rejectionReason,
                    tone: (p.status === "rejected" ? "red" : "green") as StatusTone,
                  },
                ]
              : []),
          ],
        },
        {
          title: "Summary & Diff",
          items: [{ label: "Detail", value: p.diffSummary || p.summary }],
        },
        ...(p.checks.length > 0
          ? [
              {
                title: "Pre-Flight Checks",
                items: p.checks.map((c) => ({
                  label: c.label,
                  value: c.message,
                  tone: (c.passed ? "green" : "red") as StatusTone,
                })),
              },
            ]
          : []),
      ],
    });
  };

  // Auto-focus, expand, inspect, and scroll into view when opened via deep link
  useEffect(() => {
    if (!focusedProposalId) return;
    const match = proposals.find((p) => p.id === focusedProposalId);
    if (!match) return;
    setAreaFilter("all");
    setStatusFilter("all");
    setExpandedIds((prev) => {
      const next = new Set(prev);
      next.add(match.id);
      return next;
    });
    selectProposal(match);
    setFocusedProposalId(null);
    if (typeof window !== "undefined") {
      requestAnimationFrame(() => {
        const escapedId =
          typeof CSS !== "undefined" && typeof CSS.escape === "function"
            ? CSS.escape(match.id)
            : match.id.replace(/"/g, '\\"');
        const rowEl = document.querySelector<HTMLElement>(`[data-proposal-row="${escapedId}"]`);
        rowEl?.scrollIntoView?.({ behavior: "smooth", block: "center" });
      });
    }
  }, [focusedProposalId, proposals]);

  const toggleExpand = (id: string) => {
    setExpandedIds((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  };

  const toggleCheck = (id: string) => {
    setSelectedIds((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  };

  const handleBatchApprove = async () => {
    if (approvableSelected.length === 0) return;
    setBusy(true);
    const proposalIds = approvableSelected.map((p) => p.id);

    if (isLiveServerConnected) {
      try {
        // Approve selected proposals before executing each one
        const res = await bomcadApi.batchApproveProposals(activeTenant, {
          proposal_ids: proposalIds,
        });
        const approvedIds =
          Array.isArray(res.proposals) && res.proposals.length > 0
            ? res.proposals.map((item) => String(item.id ?? "")).filter(Boolean)
            : proposalIds;

        // Execute each approved proposal via POST /proposals/{id}/execute
        const executedIds: string[] = [];
        const failedExecutions: Array<{ id: string; message: string }> = [];
        for (const id of approvedIds) {
          try {
            await bomcadApi.executeProposal(activeTenant, id);
            executedIds.push(id);
          } catch (execErr) {
            const formatted = formatApiError(execErr);
            failedExecutions.push({ id, message: `${formatted.title}: ${formatted.message}` });
          }
        }

        await invalidateAfterProposalMutation();
        setSelectedIds(new Set());

        if (failedExecutions.length === 0) {
          pushToast({
            tone: "ok",
            title: `Approved & Executed ${executedIds.length} verified drafts`,
            detail: "Posted to your books and orders.",
          });
        } else if (executedIds.length > 0) {
          pushToast({
            tone: "warn",
            title: `Approved ${approvedIds.length}, executed ${executedIds.length}, ${failedExecutions.length} awaiting retry`,
            detail: failedExecutions.map((f) => `${f.id} (${f.message})`).join(" · "),
          });
        } else {
          pushToast({
            tone: "error",
            title: `Approved ${approvedIds.length} proposals, but execution failed`,
            detail: `${failedExecutions[0]?.id}: ${failedExecutions[0]?.message} (status remains Approved — Ready to Execute)`,
          });
        }
      } catch (err) {
        reportApiError("Batch approve", err);
      } finally {
        setBusy(false);
      }
      return;
    }

    // Preview mode: move verified proposals to Approved — Ready to Execute
    const approvedSet = new Set(proposalIds);
    setPreviewProposals((prev) =>
      prev.map((p) =>
        approvedSet.has(p.id)
          ? { ...p, status: "approved" as const, version: p.version + 1, approvedBy: "studio-reviewer" }
          : p,
      ),
    );
    setSelectedIds(new Set());
    setBusy(false);
    pushToast({
      tone: "ok",
      title: `Batch Approved ${proposalIds.length} verified proposals`,
      detail: "Status set to Approved — Ready to Execute. Click Execute Now per row to commit.",
    });
  };

  const handleApproveAndExecuteSingle = async (p: NormalizedProposal) => {
    setRowBusyId(p.id);
    try {
      if (isLiveServerConnected) {
        await bomcadApi.approveProposal(activeTenant, p.id);
        try {
          await bomcadApi.executeProposal(activeTenant, p.id);
          await invalidateAfterProposalMutation();
          pushToast({
            tone: "ok",
            title: `Approved & Executed ${p.id}`,
            detail: p.title,
          });
        } catch (execErr) {
          await invalidateAfterProposalMutation();
          reportApiError(`Execute ${p.id} (approved, not yet executed)`, execErr);
        }
      } else {
        setPreviewProposals((prev) =>
          prev.map((item) =>
            item.id === p.id
              ? {
                  ...item,
                  status: "executed",
                  version: item.version + 1,
                  approvedBy: "studio-reviewer",
                  executedAt: todayIsoDate(),
                }
              : item,
          ),
        );
        pushToast({ tone: "ok", title: `Approved & Executed ${p.id} (Preview)` });
      }
    } catch (err) {
      reportApiError(`Approve ${p.id}`, err);
    } finally {
      setRowBusyId(null);
    }
  };

  const handleExecuteApproved = async (p: NormalizedProposal) => {
    setRowBusyId(p.id);
    try {
      if (isLiveServerConnected) {
        await bomcadApi.executeProposal(activeTenant, p.id);
        await invalidateAfterProposalMutation();
        pushToast({
          tone: "ok",
          title: `Executed ${p.id}`,
          detail: "Posted to workspace records.",
        });
      } else {
        setPreviewProposals((prev) =>
          prev.map((item) =>
            item.id === p.id
              ? {
                  ...item,
                  status: "executed",
                  version: item.version + 1,
                  executedAt: todayIsoDate(),
                }
              : item,
          ),
        );
        pushToast({ tone: "ok", title: `Executed ${p.id} (Preview)` });
      }
    } catch (err) {
      reportApiError(`Execute ${p.id}`, err);
    } finally {
      setRowBusyId(null);
    }
  };

  const openRejectModal = (p: NormalizedProposal) => {
    setRejectTarget(p);
    setRejectReason("");
  };

  const handleConfirmReject = async () => {
    if (!rejectTarget) return;
    const reason = rejectReason.trim() || "Rejected by reviewer";
    const target = rejectTarget;
    setRowBusyId(target.id);
    try {
      if (isLiveServerConnected) {
        await bomcadApi.rejectProposal(activeTenant, target.id, reason);
        await invalidateAfterProposalMutation();
        pushToast({ tone: "info", title: `Rejected ${target.id}`, detail: reason });
      } else {
        setPreviewProposals((prev) =>
          prev.map((item) =>
            item.id === target.id
              ? { ...item, status: "rejected", rejectionReason: reason, version: item.version + 1 }
              : item,
          ),
        );
        pushToast({ tone: "info", title: `Rejected ${target.id}`, detail: reason });
      }
      setRejectTarget(null);
      setRejectReason("");
    } catch (err) {
      reportApiError(`Reject ${target.id}`, err);
    } finally {
      setRowBusyId(null);
    }
  };

  // Automated verification checks
  const handleRunShortageAnalyzer = async () => {
    if (!canRunSimulationAnalyzers) return;
    setRunningAnalyzer("shortage");
    try {
      if (!isLiveServerConnected) {
        setAnalyzerBanner({
          tone: "info",
          text: "Shortage Check reviews inventory and supply pegging once your workspace is connected.",
        });
        pushToast({ tone: "info", title: "Shortage Check (Preview mode)" });
        return;
      }
      const res = await bomcadApi.runShortageAnalyzer(activeTenant, {
        company: activeCompany,
        stage_proposals: true,
      });
      await invalidateAfterProposalMutation();
      const report = (res.report ?? {}) as Record<string, unknown>;
      const recs = Array.isArray(report.recommendations) ? report.recommendations.length : 0;
      const staged = Array.isArray(res.staged_proposals)
        ? res.staged_proposals.length
        : Array.isArray(report.staged_proposals)
          ? report.staged_proposals.length
          : recs;
      setAnalyzerBanner({
        tone: "ok",
        text: `Shortage Check finished: ${recs} recommendations evaluated · ${staged} drafts staged for review.`,
      });
      pushToast({
        tone: "ok",
        title: `Shortage Check complete (${recs} recommendations)`,
        detail: "Approval queue refreshed.",
      });
    } catch (err) {
      reportApiError("Shortage Check", err);
    } finally {
      setRunningAnalyzer(null);
    }
  };

  const handleInvoiceFileSelect = async (file: File | null) => {
    if (!file) return;
    const lower = file.name.toLowerCase();
    const isBinary = lower.endsWith(".pdf") || lower.endsWith(".png") || lower.endsWith(".jpg");
    if (isBinary) {
      const b64 = await fileToBase64(file);
      setInvFileMeta({
        filename: file.name,
        mimeType: file.type || "application/pdf",
        contentBase64: b64,
      });
      const sizeLabel =
        file.size < 1024 ? `${file.size} B` : `${(file.size / 1024).toFixed(1)} KB`;
      setInvPayloadText(`[File loaded: ${file.name} (${sizeLabel})]`);
    } else {
      const text = await file.text();
      setInvFileMeta({ filename: file.name, mimeType: file.type || "text/plain" });
      setInvPayloadText(text);
    }
  };

  const handleRunInvoiceMatchAnalyzer = async () => {
    if (!canRunInvoiceMatchStaging) return;
    if (!invPayloadText.trim() && !invFileMeta?.contentBase64) return;
    setRunningAnalyzer("invoice-match");
    try {
      if (!isLiveServerConnected) {
        setInvoiceMatchOpen(false);
        setAnalyzerBanner({
          tone: "info",
          text: "3-Way Invoice Match checks supplier bills against purchase orders and receipts once connected.",
        });
        pushToast({ tone: "info", title: "3-Way Invoice Match (Preview mode)" });
        return;
      }
      const reqBody: Record<string, unknown> = {
        company: activeCompany,
        format: invFormat,
        payload: invPayloadText,
        stage_proposals: canRunInvoiceMatchStaging && invStageProposals,
        ...(invPoHint.trim() ? { po_id_hint: invPoHint.trim(), po_id: invPoHint.trim() } : {}),
        ...(invFileMeta
          ? {
              filename: invFileMeta.filename,
              mime_type: invFileMeta.mimeType,
              ...(invFileMeta.contentBase64 ? { content_base64: invFileMeta.contentBase64 } : {}),
            }
          : {}),
      };
      const res = await bomcadApi.runInvoiceMatchAnalyzer(activeTenant, reqBody);
      await invalidateAfterProposalMutation();
      const analyzed = Number(res.invoices_analyzed ?? 0);
      const matched = Number(res.matched_count ?? 0);
      const blocked = Number(res.blocked_count ?? 0);
      const staged = Array.isArray(res.staged_proposals) ? res.staged_proposals.length : 0;
      setInvoiceMatchOpen(false);
      setAnalyzerBanner({
        tone: blocked > 0 ? "warn" : "ok",
        text: `3-Way Invoice Match analyzed ${analyzed} invoice(s): ${matched} matched, ${blocked} blocked · ${staged} proposal(s) staged.`,
      });
      pushToast({
        tone: blocked > 0 ? "warn" : "ok",
        title: `3-Way Invoice Match complete (${matched} matched, ${blocked} blocked)`,
        detail: `${staged} draft(s) staged to Approvals.`,
      });
    } catch (err) {
      reportApiError("3-Way Invoice Match", err);
    } finally {
      setRunningAnalyzer(null);
    }
  };

  const handleRunSapAuditAnalyzer = async () => {
    if (!canRunSimulationAnalyzers) return;
    setRunningAnalyzer("sap-audit");
    try {
      if (!isLiveServerConnected) {
        setAnalyzerBanner({
          tone: "info",
          text: `${auditAnalyzerLabel} checks master and inventory records once your workspace is connected.`,
        });
        pushToast({ tone: "info", title: `${auditAnalyzerLabel} (Preview mode)` });
        return;
      }
      const res = await bomcadApi.runSapAuditAnalyzer(activeTenant, {
        company: activeCompany,
        stage_proposals: true,
      });
      await invalidateAfterProposalMutation();
      const anomaliesCount = Number(res.anomalies_count ?? 0);
      const staged = Array.isArray(res.staged_proposals) ? res.staged_proposals.length : 0;
      setAnalyzerBanner({
        tone: anomaliesCount > 0 ? "warn" : "ok",
        text: `${auditAnalyzerLabel} complete: ${anomaliesCount} anomalies detected · ${staged} repair draft(s) staged.`,
      });
      pushToast({
        tone: "ok",
        title: `${auditAnalyzerLabel} complete (${anomaliesCount} anomalies)`,
        detail: `${staged} repair draft(s) staged.`,
      });
    } catch (err) {
      reportApiError(auditAnalyzerLabel, err);
    } finally {
      setRunningAnalyzer(null);
    }
  };

  return (
    <>
      <div className="page-header">
        <div className="page-header-left">
          <h1 className="page-title">Approvals</h1>
        </div>
        <div className="page-actions">
          <div className="inline-metric">
            <span>
              {statusCounts.pending} pending · {statusCounts.approved} ready to execute
              {pendingEcos.length > 0
                ? ` · ${pendingEcos.length} ECO ${pendingEcos.length === 1 ? "CCB sign-off" : "CCB sign-offs"}`
                : ""}
            </span>
          </div>
          {caps.can_manage_agents && (
            <button
              type="button"
              className="btn"
              onClick={() => setAgentConnectOpen(true)}
              data-testid="approvals-connect-agent-btn"
              title="Connect Claude, Codex, Antigravity, or OpenCode to stage drafts here"
            >
              <Plug size={13} />
              <span>Connect Agent</span>
            </button>
          )}
          <button
            type="button"
            className="btn btn-primary"
            disabled={caps.is_agent || isAuditor || busy || approvableSelected.length === 0}
            title={
              caps.is_agent
                ? "Agent tokens cannot approve proposals; human review is required."
                : isAuditor
                  ? "Read-only Auditor role cannot approve proposals."
                  : "Approve and execute selected verified drafts"
            }
            onClick={() => void handleBatchApprove()}
            data-testid="batch-approve-btn"
          >
            <CheckCheck size={14} />
            <span>Batch Approve ({approvableSelected.length})</span>
          </button>
        </div>
      </div>

      {/* Automated Checks Strip */}
      <div className="filter-bar" data-testid="deterministic-analyzers-toolbar">
        <div className="chip-group" role="group" aria-label="Filter proposals by lifecycle status">
          {(
            [
              ["all", "All", proposals.length],
              ["pending_approval", "Pending", statusCounts.pending],
              ["approved", "Approved", statusCounts.approved],
              ["executed", "Executed", statusCounts.executed],
              ["rejected", "Rejected", statusCounts.rejected],
            ] as const
          ).map(([key, label, count]) => (
            <button
              key={key}
              type="button"
              className={`filter-chip${statusFilter === key ? " active" : ""}`}
              onClick={() => setStatusFilter(key)}
            >
              <span>{label}</span>
              <span className="num cell-muted">{count}</span>
            </button>
          ))}
        </div>

        <div style={{ display: "flex", gap: 6, flexWrap: "wrap", alignItems: "center" }}>
          <div className="segmented" role="group" aria-label="Filter proposals by area">
            {(["all", "engineering", "operations", "books"] as const).map((a) => (
              <button
                key={a}
                type="button"
                className={areaFilter === a ? "active" : ""}
                onClick={() => setAreaFilter(a)}
              >
                {a === "all" ? "All Areas" : a.charAt(0).toUpperCase() + a.slice(1)}
              </button>
            ))}
          </div>
          {canRunSimulationAnalyzers && (
            <button
              type="button"
              className="btn"
              data-testid="run-shortage-analyzer-btn"
              disabled={runningAnalyzer !== null}
              onClick={() => void handleRunShortageAnalyzer()}
            >
              {runningAnalyzer === "shortage" ? <RefreshCw size={13} /> : <Zap size={13} />}
              <span>Shortage Check</span>
            </button>
          )}
          {canRunInvoiceMatchStaging && (
            <button
              type="button"
              className="btn"
              data-testid="run-invoice-match-btn"
              disabled={runningAnalyzer !== null}
              onClick={() => setInvoiceMatchOpen(true)}
            >
              <FileSearch size={13} />
              <span>3-Way Invoice Match</span>
            </button>
          )}
          {canRunSimulationAnalyzers && (
            <button
              type="button"
              className="btn"
              data-testid="run-sap-audit-btn"
              disabled={runningAnalyzer !== null}
              onClick={() => void handleRunSapAuditAnalyzer()}
            >
              {runningAnalyzer === "sap-audit" ? <RefreshCw size={13} /> : <ShieldCheck size={13} />}
              <span>{showHanaTabs ? "SAP Audit" : "Data Audit"}</span>
            </button>
          )}
        </div>
      </div>

      {analyzerBanner && (
        <div
          className={`banner ${
            analyzerBanner.tone === "ok"
              ? "banner-ok"
              : analyzerBanner.tone === "warn"
                ? "banner-warn"
                : "banner-info"
          }`}
          data-testid="analyzer-result-banner"
        >
          {analyzerBanner.text}
        </div>
      )}

      {/* Pending ECO CCB Sign-Offs */}
      {showPendingEcosSection && (
        <div className="card" data-testid="pending-eco-ccb-section">
          <div className="card-header">
            <h2 className="card-title" style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
              <GitCompare size={14} />
              <span>Pending ECO CCB Sign-Offs</span>
            </h2>
            <span className="cell-muted num">{pendingEcos.length} in review</span>
          </div>
          <div className="table-wrap">
            <table className="data-table">
              <thead>
                <tr>
                  <th style={{ width: 148 }}>ECO</th>
                  <th>Change &amp; Stage</th>
                  <th style={{ width: 156 }}>Part &amp; Revision</th>
                  <th style={{ width: 140 }}>Status</th>
                  <th className="r" style={{ width: 168 }} />
                </tr>
              </thead>
              <tbody>
                {pendingEcos.map((eco) => {
                  const stageNames = Array.isArray(eco.active_stage_names)
                    ? (eco.active_stage_names as string[]).filter(Boolean).join(", ")
                    : typeof eco.active_stage_name === "string"
                      ? eco.active_stage_name
                      : "";
                  const isOverdue = eco.is_overdue === true;
                  const metaLine = [
                    stageNames ? `Stage: ${stageNames}` : "",
                    eco.lane ? formatEnumLabel(eco.lane) : "CCB Review",
                    eco.due_date ? `Due ${eco.due_date}` : "",
                  ].filter(Boolean).join(" · ");
                  const revTag = eco.from_rev || eco.to_rev ? ` (${eco.from_rev || "—"} → ${eco.to_rev || "—"})` : "";
                  return (
                    <tr key={eco.eco_id} data-testid={`pending-eco-row-${eco.eco_id}`} onClick={() => openEcoSignoff(eco.eco_id)}>
                      <td className="mono" style={{ fontWeight: 600, whiteSpace: "nowrap" }}>{eco.eco_id}</td>
                      <td>
                        <div className="payee-cell">
                          <span className="payee-name">{eco.title || eco.eco_id}</span>
                          <span className="payee-memo">{metaLine}</span>
                        </div>
                      </td>
                      <td className="mono" style={{ whiteSpace: "nowrap", fontSize: "12.5px" }}>{eco.part_id}{revTag}</td>
                      <td>
                        <span className={`status-signal ${isOverdue ? "err" : "warn"}`}>
                          <span className="dot" />
                          <span>{isOverdue ? "Overdue CCB" : "Awaiting Sign-Off"}</span>
                        </span>
                      </td>
                      <td className="r" onClick={(e) => e.stopPropagation()}>
                        <RowActionMenu
                          primary={{ label: "Review & Sign Off", testId: `pending-eco-review-btn-${eco.eco_id}`, onClick: () => openEcoSignoff(eco.eco_id) }}
                          menuLabel={`Actions for ECO ${eco.eco_id}`}
                        />
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
        </div>
      )}

      {/* Pending drafts table with expandable payload preview */}
      <div className="card">
        <div className="table-wrap">
          <table className="data-table">
            <thead>
              <tr>
                <th style={{ width: 28 }} aria-label="Expand" />
                <th style={{ width: 28 }} aria-label="Select" />
                <th style={{ width: 148 }}>Draft</th>
                <th>Action &amp; Summary</th>
                <th style={{ width: 72, whiteSpace: "nowrap" }}>Checks</th>
                <th className="r" style={{ width: 108, whiteSpace: "nowrap" }}>Impact</th>
                <th style={{ width: 196 }}>Status</th>
                <th className="r" style={{ width: 168 }} />
              </tr>
            </thead>
            <tbody>
              {visible.length === 0 ? (
                <tr>
                  <td colSpan={8} style={{ textAlign: "center", color: "var(--ink-muted)", padding: 20 }}>
                    {proposalsQuery.isLoading
                      ? "Loading pending drafts…"
                      : "No drafts match the selected filters."}
                  </td>
                </tr>
              ) : (
                visible.map((p) => {
                  const decisionAccess = proposalDecisionAccess(p);
                  const canDecideRow = decisionAccess.allowed;
                  const canApprove = p.status === "pending_approval" && p.verified;
                  const canExecute = p.status === "approved";
                  const canReject =
                    p.status === "pending_approval" ||
                    p.status === "approved" ||
                    p.status === "blocked";
                  const canSelectRow = canApprove && canDecideRow;
                  const checked = selectedIds.has(p.id);
                  const expanded = expandedIds.has(p.id);
                  const meta = statusMeta(p);
                  const isRowBusy = busy || rowBusyId === p.id;
                  const signalClass =
                    p.status === "executed" || (p.status === "pending_approval" && p.verified)
                      ? "ok"
                      : p.status === "blocked"
                        ? "err"
                        : p.status === "approved" || p.status === "pending_approval"
                          ? "warn"
                          : "neutral";

                  return (
                    <Fragment key={p.id}>
                      <tr
                        data-proposal-row={p.id}
                        className={focusedId === p.id ? "selected" : undefined}
                        onClick={() => selectProposal(p)}
                      >
                        <td onClick={(e) => e.stopPropagation()} style={{ paddingRight: 2 }}>
                          <button
                            type="button"
                            className="icon-btn"
                            aria-label={`Toggle details for ${p.id}`}
                            aria-expanded={expanded}
                            onClick={() => toggleExpand(p.id)}
                          >
                            {expanded ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
                          </button>
                        </td>
                        <td onClick={(e) => e.stopPropagation()} style={{ paddingLeft: 2, paddingRight: 4 }}>
                          <input
                            type="checkbox"
                            disabled={!canSelectRow}
                            checked={canSelectRow && checked}
                            onChange={() => toggleCheck(p.id)}
                            title={!canDecideRow ? decisionAccess.reason : undefined}
                            aria-label={`Select ${p.id}`}
                          />
                        </td>
                        <td style={{ whiteSpace: "nowrap" }}>
                          <div className="mono" style={{ fontSize: "12.5px", fontWeight: 550 }}>
                            {p.id}
                          </div>
                          <div className="cell-muted" style={{ fontSize: "11.5px" }}>
                            {formatEnumLabel(p.area)} · {formatEnumLabel(p.kind)}
                          </div>
                        </td>
                        <td style={{ minWidth: 180 }}>
                          <div className="payee-cell">
                            <span className="payee-name">{p.title}</span>
                            {p.summary && <span className="payee-memo">{p.summary}</span>}
                          </div>
                        </td>
                        <td className="mono num" style={{ whiteSpace: "nowrap", fontSize: "12.5px" }}>
                          <span
                            className={`status-signal ${
                              p.checksPassed === p.checksTotal && p.status !== "blocked" ? "ok" : "err"
                            }`}
                          >
                            <span className="dot" />
                            <span>
                              {p.checksPassed}/{p.checksTotal}
                            </span>
                          </span>
                        </td>
                        <td className="r mono num" style={{ whiteSpace: "nowrap" }}>
                          {p.impactValue}
                        </td>
                        <td>
                          <span
                            className={`status-signal ${signalClass}`}
                            data-testid={`proposal-status-${p.id}`}
                          >
                            {p.status === "executed" ? (
                              <CheckCircle2 size={12} style={{ color: "var(--ok-ink)", flexShrink: 0 }} />
                            ) : (
                              <span className="dot" />
                            )}
                            <span>{meta.label}</span>
                          </span>
                          {(canApprove || canExecute || canReject) &&
                            !canDecideRow &&
                            decisionAccess.reason && (
                              <div
                                className="cell-muted"
                                style={{ fontSize: "11px", lineHeight: 1.25, marginTop: 2 }}
                                title={decisionAccess.reason}
                                data-testid={`proposal-role-note-${p.id}`}
                              >
                                {decisionAccess.reason}
                              </div>
                            )}
                        </td>
                        <td className="r" onClick={(e) => e.stopPropagation()}>
                          <RowActionMenu
                            primary={
                              canDecideRow && canApprove
                                ? {
                                    label: "Approve",
                                    disabled: isRowBusy,
                                    onClick: () => void handleApproveAndExecuteSingle(p),
                                    title: "Approve and immediately execute this draft",
                                    testId: `approve-execute-btn-${p.id}`,
                                  }
                                : canDecideRow && canExecute
                                  ? {
                                      label: "Execute Now",
                                      disabled: isRowBusy,
                                      onClick: () => void handleExecuteApproved(p),
                                      title: "Execute approved draft",
                                      testId: `execute-now-btn-${p.id}`,
                                    }
                                  : undefined
                            }
                            secondary={
                              canDecideRow && canReject
                                ? {
                                    label: "Reject",
                                    tone: "danger",
                                    disabled: isRowBusy,
                                    onClick: () => openRejectModal(p),
                                    title: "Reject draft with reason",
                                    testId: `reject-btn-${p.id}`,
                                  }
                                : undefined
                            }
                            overflow={[
                              {
                                label: expanded ? "Hide diff preview" : "Show diff preview",
                                onClick: () => toggleExpand(p.id),
                              },
                              {
                                label: "Inspect details",
                                onClick: () => selectProposal(p),
                              },
                            ]}
                            menuLabel={`Actions for proposal ${p.id}`}
                          />
                        </td>
                      </tr>
                      {expanded && (
                        <tr data-testid={`proposal-detail-${p.id}`}>
                          <td
                            colSpan={8}
                            style={{
                              background: "var(--bg-subtle)",
                              padding: "12px 16px",
                              cursor: "default",
                            }}
                            onClick={(e) => e.stopPropagation()}
                          >
                            {renderPayloadPreview(p)}
                          </td>
                        </tr>
                      )}
                    </Fragment>
                  );
                })
              )}
            </tbody>
          </table>
        </div>
      </div>

      {/* Reject Proposal Drawer with Custom Rejection Reason */}
      <DrawerModal
        open={rejectTarget !== null}
        onClose={() => {
          setRejectTarget(null);
          setRejectReason("");
        }}
        title={`Reject Proposal ${rejectTarget?.id ?? ""}`}
        subtitle={rejectTarget?.title}
        variant="modal"
        width="sm"
        testId="reject-proposal-modal"
        footer={
          <>
            <button
              type="button"
              className="btn"
              onClick={() => {
                setRejectTarget(null);
                setRejectReason("");
              }}
            >
              Cancel
            </button>
            <button
              type="button"
              className="btn btn-danger"
              disabled={!rejectReason.trim() || rowBusyId !== null}
              onClick={() => void handleConfirmReject()}
              data-testid="confirm-reject-btn"
            >
              <XCircle size={13} />
              <span>Confirm Rejection</span>
            </button>
          </>
        }
      >
        <div className="field">
          <label htmlFor="proposal-reject-reason">Audit Rejection Reason (required)</label>
          <textarea
            id="proposal-reject-reason"
            className="textarea"
            rows={3}
            placeholder="e.g. Price variance exceeds contract terms; await revised vendor credit note."
            value={rejectReason}
            onChange={(e) => setRejectReason(e.target.value)}
            data-testid="reject-reason-input"
          />
        </div>
      </DrawerModal>

      {/* 3-Way Invoice Match Drawer */}
      {canRunInvoiceMatchStaging && (
      <DrawerModal
        open={invoiceMatchOpen}
        onClose={() => setInvoiceMatchOpen(false)}
        title="3-Way Invoice Match"
        subtitle="Match a supplier invoice (XRechnung, CFDI, X12 810, IDoc, or PDF) against purchase orders and goods receipts."
        variant="drawer"
        width="md"
        testId="invoice-match-modal"
        footer={
          <>
            <button type="button" className="btn" onClick={() => setInvoiceMatchOpen(false)}>
              Cancel
            </button>
            <button
              type="button"
              className="btn btn-primary"
              disabled={runningAnalyzer !== null || (!invPayloadText.trim() && !invFileMeta?.contentBase64)}
              onClick={() => void handleRunInvoiceMatchAnalyzer()}
              data-testid="submit-invoice-match-btn"
            >
              <FileSearch size={13} />
              <span>{runningAnalyzer === "invoice-match" ? "Analyzing…" : "Run 3-Way Match"}</span>
            </button>
          </>
        }
      >
        <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
          <div className="form-grid">
            <div className="field">
              <label htmlFor="inv-match-format">Invoice Format</label>
              <select
                id="inv-match-format"
                className="select"
                value={invFormat}
                onChange={(e) =>
                  setInvFormat(
                    e.target.value as "auto" | "xrechnung" | "cfdi" | "x12_810" | "idoc_invoic02",
                  )
                }
              >
                <option value="auto">Auto-Detect (XML / EDI / IDoc)</option>
                <option value="xrechnung">XRechnung UBL 2.1 XML</option>
                <option value="cfdi">Mexico SAT CFDI 4.0 XML</option>
                <option value="x12_810">ANSI X12 810 EDI</option>
                <option value="idoc_invoic02">SAP IDoc INVOIC02</option>
              </select>
            </div>
            <div className="field">
              <label htmlFor="inv-match-po-hint">PO Number Hint (optional)</label>
              <input
                id="inv-match-po-hint"
                type="text"
                className="input mono"
                placeholder="e.g. PO-4418"
                value={invPoHint}
                onChange={(e) => setInvPoHint(e.target.value)}
              />
            </div>
          </div>

          <div className="field">
            <label>Upload Supplier Invoice File (.xml, .edi, .txt, .pdf)</label>
            <label className="btn" style={{ cursor: "pointer", width: "fit-content" }}>
              <FileSearch size={13} />
              <span>{invFileMeta ? `Loaded: ${invFileMeta.filename}` : "Choose Invoice File"}</span>
              <input
                type="file"
                accept=".xml,.edi,.txt,.pdf,.x12"
                hidden
                onChange={(e) => void handleInvoiceFileSelect(e.target.files?.[0] ?? null)}
              />
            </label>
          </div>

          <div className="field">
            <label htmlFor="inv-match-payload">Or Paste Raw XML / EDI / IDoc Payload</label>
            <textarea
              id="inv-match-payload"
              className="textarea mono"
              rows={8}
              placeholder="<Invoice xmlns=... or ISA*00*..."
              value={invPayloadText}
              onChange={(e) => {
                setInvPayloadText(e.target.value);
                if (invFileMeta?.contentBase64) setInvFileMeta(null);
              }}
            />
          </div>

          {canRunInvoiceMatchStaging && (
            <label style={{ display: "inline-flex", alignItems: "center", gap: 6, fontSize: "var(--text-sm)" }}>
              <input
                type="checkbox"
                checked={invStageProposals}
                onChange={(e) => setInvStageProposals(e.target.checked)}
              />
              <span>Stage verified AP bill / block drafts directly into Approvals</span>
            </label>
          )}
        </div>
      </DrawerModal>
      )}
    </>
  );
}
