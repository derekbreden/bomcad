import { useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { Check, Copy, Download, Printer, RefreshCw } from "lucide-react";

import { bomcadApi } from "../../../api/client";
import { DrawerModal } from "../../../components/DrawerModal";
import { formatShortDate, triggerBlobDownload } from "../../../lib/format";
import { escapeHtml, printDocument } from "../../../lib/printDocument";
import type { WorkspaceVerificationReport } from "../../../types/domain";

export interface VerifyBooksDrawerProps {
  open: boolean;
  onClose: () => void;
  tenant: string;
  company?: string;
  companyName: string;
}

function buildPrintableHtml(report: WorkspaceVerificationReport): string {
  const statusText = report.passed ? "All checks passed" : "Issues found";
  const rows = report.checks
    .map((check) => {
      const issuesHtml =
        check.issues.length > 0
          ? `<ul class="issues">${check.issues
              .map((issue) => `<li>${escapeHtml(issue)}</li>`)
              .join("")}</ul>`
          : "";
      return `<tr>
        <td class="label">${escapeHtml(check.label)}</td>
        <td class="status ${check.passed ? "ok" : "err"}">${check.passed ? "Verified" : "Issue"}</td>
        <td class="summary">${escapeHtml(check.summary)}${issuesHtml}</td>
        <td class="num">${check.count.toLocaleString()}</td>
      </tr>`;
    })
    .join("");

  const closedText =
    report.closed_periods.length > 0 ? report.closed_periods.join(", ") : "None closed yet";

  return `<!DOCTYPE html>
<html>
<head>
  <meta charset="utf-8" />
  <title>Ledger Verification — ${escapeHtml(report.company_name)}</title>
  <style>
    @page { margin: 0.6in; }
    body { font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif; color: #0a2540; margin: 0; font-size: 12px; line-height: 1.45; }
    header { display: flex; justify-content: space-between; align-items: baseline; border-bottom: 1px solid #cbd5e1; padding-bottom: 12px; margin-bottom: 16px; }
    h1 { font-size: 18px; margin: 0; font-weight: 600; }
    .meta { color: #475569; font-size: 11px; margin-top: 4px; }
    .verdict { font-weight: 600; font-size: 13px; color: ${report.passed ? "#166534" : "#b42318"}; }
    table { width: 100%; border-collapse: collapse; margin-top: 8px; }
    th, td { text-align: left; padding: 8px 6px; border-bottom: 1px solid #e2e8f0; vertical-align: top; }
    th { font-size: 10px; text-transform: uppercase; letter-spacing: 0.05em; color: #64748b; }
    td.num, th.num { text-align: right; font-variant-numeric: tabular-nums; }
    td.label { font-weight: 600; white-space: nowrap; }
    td.status.ok { color: #166534; font-weight: 600; }
    td.status.err { color: #b42318; font-weight: 600; }
    .issues { margin: 4px 0 0; padding-left: 16px; color: #b42318; }
    footer { margin-top: 18px; padding-top: 10px; border-top: 1px solid #e2e8f0; font-size: 11px; color: #475569; }
    .mono { font-family: ui-monospace, SFMono-Regular, Menlo, monospace; font-size: 10.5px; word-break: break-all; }
  </style>
</head>
<body>
  <header>
    <div>
      <h1>Books Verification Summary</h1>
      <div class="meta">${escapeHtml(report.company_name)} (${escapeHtml(report.company_code)}) · ${escapeHtml(report.currency)} · Checked ${escapeHtml(report.verified_at)}</div>
    </div>
    <div class="verdict">${statusText}</div>
  </header>
  <table>
    <thead>
      <tr>
        <th>Check</th>
        <th>Status</th>
        <th>Findings</th>
        <th class="num">Records</th>
      </tr>
    </thead>
    <tbody>${rows}</tbody>
  </table>
  <footer>
    <div>Events checked: ${report.event_count.toLocaleString()} (sequence #${report.latest_seq.toLocaleString()}) · Closed periods: ${escapeHtml(closedText)} · Bomcad ${escapeHtml(report.bomcad_version)}</div>
    <div style="margin-top: 4px;">Audit digest (SHA-256): <span class="mono">${escapeHtml(report.audit_digest_sha256)}</span></div>
  </footer>
</body>
</html>`;
}

function formatPlainSummary(report: WorkspaceVerificationReport): string {
  const lines = [
    `Books Verification — ${report.company_name} (${report.company_code})`,
    `Status: ${report.passed ? "All checks passed" : "Issues found"}`,
    `Checked: ${report.verified_at} | Events: ${report.event_count} (seq #${report.latest_seq}) | Bomcad ${report.bomcad_version}`,
    "",
    ...report.checks.flatMap((c) => [
      `[${c.passed ? "OK" : "FAIL"}] ${c.label}: ${c.summary}`,
      ...c.issues.map((issue) => `       - ${issue}`),
    ]),
    "",
    `Closed periods: ${report.closed_periods.length > 0 ? report.closed_periods.join(", ") : "None"}`,
    `Audit digest (SHA-256): ${report.audit_digest_sha256}`,
  ];
  return lines.join("\n");
}

export function VerifyBooksDrawer({
  open,
  onClose,
  tenant,
  company,
  companyName,
}: VerifyBooksDrawerProps) {
  const [copied, setCopied] = useState(false);

  const verifyQ = useQuery({
    queryKey: ["workspace-verify", tenant, company ?? ""],
    queryFn: () => bomcadApi.verifyWorkspace(tenant, company ? { company } : undefined),
    enabled: open && Boolean(tenant),
    staleTime: 0,
  });

  const report = verifyQ.data;

  const handleCopy = async () => {
    if (!report || typeof navigator === "undefined" || !navigator.clipboard) return;
    await navigator.clipboard.writeText(formatPlainSummary(report));
    setCopied(true);
    window.setTimeout(() => setCopied(false), 1800);
  };

  const handleDownloadJson = () => {
    if (!report) return;
    const day = report.verified_at.slice(0, 10);
    const filename = `verification-${report.company_code.toLowerCase()}-${day}.json`;
    const blob = new Blob([JSON.stringify(report, null, 2)], { type: "application/json" });
    triggerBlobDownload(blob, filename);
  };

  const handlePrint = () => {
    if (!report) return;
    printDocument(
      buildPrintableHtml(report),
      `Books Verification - ${report.company_name} (${report.verified_at.slice(0, 10)})`,
    );
  };

  return (
    <DrawerModal
      open={open}
      onClose={onClose}
      title="Verify books"
      subtitle={`${companyName || company} · Live replay from the ledger`}
      width="lg"
      testId="verify-books-drawer"
      footer={
        <div
          style={{
            display: "flex",
            alignItems: "center",
            justifyContent: "space-between",
            gap: 8,
            width: "100%",
            flexWrap: "wrap",
          }}
        >
          <button
            type="button"
            className="btn"
            onClick={() => void verifyQ.refetch()}
            disabled={verifyQ.isFetching}
            data-testid="verify-books-rerun-btn"
          >
            <RefreshCw size={13} />
            <span>{verifyQ.isFetching ? "Checking…" : "Run again"}</span>
          </button>
          <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
            <button
              type="button"
              className="btn"
              onClick={() => void handleCopy()}
              disabled={!report}
              data-testid="verify-books-copy-btn"
            >
              {copied ? <Check size={13} /> : <Copy size={13} />}
              <span>{copied ? "Copied" : "Copy summary"}</span>
            </button>
            <button
              type="button"
              className="btn"
              onClick={handleDownloadJson}
              disabled={!report}
              data-testid="verify-books-json-btn"
            >
              <Download size={13} />
              <span>Export JSON</span>
            </button>
            <button
              type="button"
              className="btn btn-primary"
              onClick={handlePrint}
              disabled={!report}
              data-testid="verify-books-print-btn"
            >
              <Printer size={13} />
              <span>Print / Save PDF</span>
            </button>
          </div>
        </div>
      }
    >
      {verifyQ.isLoading && (
        <div style={{ padding: "24px 0", color: "var(--ink-muted)", fontSize: 13 }}>
          Replaying journal entries, stock layers, deposits, and closed periods…
        </div>
      )}

      {verifyQ.isError && (
        <div
          style={{
            padding: "12px 14px",
            borderRadius: 6,
            border: "1px solid var(--line-default)",
            color: "var(--err-ink)",
            fontSize: 13,
          }}
        >
          Could not run verification: {(verifyQ.error as Error)?.message || "Unexpected error"}
        </div>
      )}

      {report && (
        <div style={{ display: "flex", flexDirection: "column", gap: 20 }}>
          {/* Calm single-line verdict strip */}
          <div
            style={{
              display: "flex",
              alignItems: "baseline",
              justifyContent: "space-between",
              gap: 12,
              paddingBottom: 14,
              borderBottom: "1px solid var(--line-default)",
              flexWrap: "wrap",
            }}
          >
            <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
              <span
                aria-hidden="true"
                style={{
                  width: 8,
                  height: 8,
                  borderRadius: "50%",
                  background: report.passed ? "var(--ok-dot)" : "var(--err-dot)",
                  display: "inline-block",
                  flexShrink: 0,
                }}
              />
              <span
                style={{
                  fontSize: 15,
                  fontWeight: 600,
                  color: report.passed ? "var(--ink-primary)" : "var(--err-ink)",
                }}
                data-testid="verify-books-verdict"
              >
                {report.passed
                  ? "Every balance and period ties out"
                  : "One or more checks found an issue"}
              </span>
            </div>
            <span
              style={{
                fontSize: 12,
                color: "var(--ink-muted)",
                fontVariantNumeric: "tabular-nums",
              }}
            >
              {report.event_count.toLocaleString()} events · seq #{report.latest_seq.toLocaleString()} ·{" "}
              {formatShortDate(report.verified_at.slice(0, 10), true)}
            </span>
          </div>

          {/* Hairline check table */}
          <table
            style={{
              width: "100%",
              borderCollapse: "collapse",
              fontSize: 13,
            }}
            data-testid="verify-books-table"
          >
            <thead>
              <tr style={{ borderBottom: "1px solid var(--line-default)" }}>
                <th
                  style={{
                    textAlign: "left",
                    padding: "0 8px 8px 0",
                    fontSize: 11,
                    fontWeight: 600,
                    textTransform: "uppercase",
                    letterSpacing: "0.04em",
                    color: "var(--ink-muted)",
                  }}
                >
                  Check
                </th>
                <th
                  style={{
                    textAlign: "left",
                    padding: "0 8px 8px",
                    fontSize: 11,
                    fontWeight: 600,
                    textTransform: "uppercase",
                    letterSpacing: "0.04em",
                    color: "var(--ink-muted)",
                  }}
                >
                  Result
                </th>
                <th
                  style={{
                    textAlign: "right",
                    padding: "0 0 8px 8px",
                    fontSize: 11,
                    fontWeight: 600,
                    textTransform: "uppercase",
                    letterSpacing: "0.04em",
                    color: "var(--ink-muted)",
                  }}
                >
                  Records
                </th>
              </tr>
            </thead>
            <tbody>
              {report.checks.map((check) => (
                <tr
                  key={check.id}
                  style={{ borderBottom: "1px solid var(--line-subtle)" }}
                  data-testid={`verify-check-${check.id}`}
                >
                  <td
                    style={{
                      padding: "11px 8px 11px 0",
                      verticalAlign: "top",
                      whiteSpace: "nowrap",
                    }}
                  >
                    <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                      <span
                        aria-hidden="true"
                        style={{
                          width: 6,
                          height: 6,
                          borderRadius: "50%",
                          background: check.passed ? "var(--ok-dot)" : "var(--err-dot)",
                          flexShrink: 0,
                        }}
                      />
                      <span style={{ fontWeight: 500, color: "var(--ink-primary)" }}>
                        {check.label}
                      </span>
                    </div>
                  </td>
                  <td
                    style={{
                      padding: "11px 8px",
                      verticalAlign: "top",
                      color: check.passed ? "var(--ink-secondary)" : "var(--err-ink)",
                    }}
                  >
                    <div>{check.summary}</div>
                    {check.issues.length > 0 && (
                      <ul
                        style={{
                          margin: "6px 0 0",
                          paddingLeft: 16,
                          fontSize: 12,
                          color: "var(--err-ink)",
                        }}
                      >
                        {check.issues.map((issue, idx) => (
                          <li key={idx}>{issue}</li>
                        ))}
                      </ul>
                    )}
                  </td>
                  <td
                    style={{
                      padding: "11px 0 11px 8px",
                      verticalAlign: "top",
                      textAlign: "right",
                      color: "var(--ink-muted)",
                      fontVariantNumeric: "tabular-nums",
                      whiteSpace: "nowrap",
                    }}
                  >
                    {check.count.toLocaleString()}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>

          {/* Quiet CPA workpaper stamp */}
          <div
            style={{
              padding: "12px 14px",
              borderRadius: 6,
              background: "var(--bg-subtle)",
              border: "1px solid var(--line-subtle)",
              display: "flex",
              flexDirection: "column",
              gap: 6,
              fontSize: 12,
              color: "var(--ink-secondary)",
            }}
          >
            <div style={{ display: "flex", justifyContent: "space-between", gap: 12, flexWrap: "wrap" }}>
              <span>
                Closed periods:{" "}
                <strong style={{ color: "var(--ink-primary)", fontWeight: 500 }}>
                  {report.closed_periods.length > 0
                    ? report.closed_periods.join(", ")
                    : "None closed yet"}
                </strong>
              </span>
              <span style={{ color: "var(--ink-muted)" }}>Bomcad {report.bomcad_version}</span>
            </div>
            <div>
              <span style={{ color: "var(--ink-muted)" }}>Audit digest (SHA-256): </span>
              <code
                style={{
                  fontFamily: "ui-monospace, SFMono-Regular, Menlo, monospace",
                  fontSize: 11,
                  color: "var(--ink-primary)",
                  wordBreak: "break-all",
                }}
                data-testid="verify-books-digest"
              >
                {report.audit_digest_sha256}
              </code>
            </div>
          </div>
        </div>
      )}
    </DrawerModal>
  );
}
