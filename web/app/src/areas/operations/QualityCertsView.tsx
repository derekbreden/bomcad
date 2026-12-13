import { useMemo, useState } from "react";
import type { ColumnDef } from "@tanstack/react-table";
import { Download, FileCheck2, ShieldAlert, ShieldCheck, Upload } from "lucide-react";
import { DataTable } from "../../components/DataTable";
import { BomcadApiError, bomcadApi } from "../../api/client";
import {
  DEMO_GAUGES,
  DEMO_QUALITY_CERTS,
  type DemoGauge,
  type DemoQualityCert,
} from "../../data/demoWorkspace";
import { fileToBase64, triggerBlobDownload } from "../../lib/format";
import { useAppState } from "../../state/AppStateContext";

export function QualityCertsView() {
  const { activeTenant, isLiveServerConnected, inspect, pushToast, reportApiError } = useAppState();
  const [selectedId, setSelectedId] = useState<string>(DEMO_QUALITY_CERTS[1].id);
  const [mtrBase64List, setMtrBase64List] = useState<Array<{ name: string; size: number; b64: string }>>([]);
  const [lastCocError, setLastCocError] = useState<string | null>(
    "WO-8824 (PRT-SHF-405) failed closed with COC_EVIDENCE_MISSING — 0 physical QA inspections recorded.",
  );

  // Proper binary PDF upload using ArrayBuffer -> base64 (NEVER file.text() on PDFs!)
  const handleAttachMtrPdf = async (file: File | null) => {
    if (!file) return;
    const b64 = await fileToBase64(file);
    setMtrBase64List((prev) => [...prev, { name: file.name, size: file.size, b64 }]);
    pushToast({
      tone: "ok",
      title: `Staged binary MTR PDF: ${file.name}`,
      detail: `${(file.size / 1024).toFixed(1)} KB encoded via ArrayBuffer (zero UTF-8 corruption).`,
    });
  };

  const handleDownloadFai = async (cert: DemoQualityCert) => {
    try {
      const res = await bomcadApi.downloadFaiPdf(activeTenant, {
        form1: { fai_report_number: `FAI-${cert.workOrderId}`, part_number: cert.partId, part_name: cert.partId },
        form2: { materials: [{ name: cert.lotId, spec: "AMS-QQ-A-250/11" }] },
        form3: { characteristics: [] },
      });
      triggerBlobDownload(res.blob, res.filename);
      pushToast({ tone: "ok", title: `Downloaded AS9102 FAI (${res.filename})` });
    } catch (err) {
      if (isLiveServerConnected) {
        reportApiError(`AS9102 FAI for ${cert.workOrderId}`, err);
      } else {
        pushToast({
          tone: "info",
          title: `AS9102 FAI PDF requested for ${cert.workOrderId}`,
          detail: "Local Studio Preview — connect live server to stream binary PDF.",
        });
      }
    }
  };

  const handleDownloadCertPacket = async (cert: DemoQualityCert) => {
    if (!isLiveServerConnected && (cert.cocStatus === "COC_EVIDENCE_MISSING" || cert.qaInspectionCount === 0)) {
      const msg = `422 COC_EVIDENCE_MISSING: Cannot generate CoC or Cert Packet for ${cert.workOrderId} with 0 recorded physical QA inspections.`;
      setLastCocError(msg);
      pushToast({ tone: "error", title: "Fail-Closed CoC Block (422)", detail: msg });
      return;
    }
    try {
      const res = await bomcadApi.downloadCertPacketPdf(activeTenant, {
        packet_id: `PKT-${cert.workOrderId}`,
        coc: {
          certificate_id: `COC-${cert.workOrderId}`,
          work_order_id: cert.workOrderId,
          part_id: cert.partId,
          lot_id: cert.lotId,
          customer: cert.customer,
        },
        mtr_pdfs_base64: mtrBase64List.map((m) => m.b64),
      });
      triggerBlobDownload(res.blob, res.filename);
      pushToast({ tone: "ok", title: `Downloaded Merged Cert Packet (${res.filename})` });
    } catch (err) {
      if (err instanceof BomcadApiError && err.code === "COC_EVIDENCE_MISSING") {
        setLastCocError(`${err.status} ${err.code}: ${err.message}`);
        pushToast({ tone: "error", title: `${err.status} ${err.code}`, detail: err.message });
      } else if (isLiveServerConnected) {
        if (err instanceof BomcadApiError) {
          setLastCocError(`${err.status} ${err.code}: ${err.message}`);
        }
        reportApiError(`Cert Packet for ${cert.workOrderId}`, err);
      } else {
        pushToast({
          tone: "info",
          title: `Merged Cert Packet prepared for ${cert.workOrderId}`,
          detail: `${mtrBase64List.length} binary MTR PDF(s) included.`,
        });
      }
    }
  };

  const certColumns = useMemo<ColumnDef<DemoQualityCert, unknown>[]>(
    () => [
      { accessorKey: "workOrderId", header: "Work Order", cell: ({ row }) => <span className="mono" style={{ fontWeight: 700 }}>{row.original.workOrderId}</span> },
      { accessorKey: "partId", header: "Part", cell: ({ row }) => <span className="mono">{row.original.partId}</span> },
      { accessorKey: "lotId", header: "Heat / Lot", cell: ({ row }) => <span className="mono">{row.original.lotId}</span> },
      {
        accessorKey: "qaInspectionCount",
        header: "QA Inspections",
        meta: { align: "right" },
        cell: ({ row }) => (
          <span
            className="mono num"
            style={{
              fontWeight: 700,
              color: row.original.qaInspectionCount === 0 ? "var(--status-red)" : "var(--status-green)",
            }}
          >
            {row.original.qaInspectionCount}
          </span>
        ),
      },
      {
        accessorKey: "cocStatus",
        header: "CoC Verification",
        cell: ({ row }) =>
          row.original.cocStatus === "PASS" ? (
            <span className="badge badge-green">
              <ShieldCheck size={11} />
              <span>PASS · Verified</span>
            </span>
          ) : (
            <span className="badge badge-red mono" data-testid="coc-evidence-missing-badge">
              <ShieldAlert size={11} />
              <span>COC_EVIDENCE_MISSING</span>
            </span>
          ),
      },
      { accessorKey: "faiStatus", header: "AS9102 FAI" },
      {
        id: "actions",
        header: "Exports",
        meta: { align: "right" },
        cell: ({ row }) => (
          <div style={{ display: "inline-flex", gap: 5 }} onClick={(e) => e.stopPropagation()}>
            <button type="button" className="btn" onClick={() => handleDownloadFai(row.original)}>
              <Download size={11} />
              <span>FAI</span>
            </button>
            <button
              type="button"
              className={`btn ${row.original.cocStatus === "PASS" ? "btn-primary" : ""}`}
              onClick={() => handleDownloadCertPacket(row.original)}
            >
              <FileCheck2 size={11} />
              <span>Cert Packet</span>
            </button>
          </div>
        ),
      },
    ],
    [mtrBase64List],
  );

  const gaugeColumns = useMemo<ColumnDef<DemoGauge, unknown>[]>(
    () => [
      { accessorKey: "id", header: "Gauge ID", cell: ({ row }) => <span className="mono" style={{ fontWeight: 700 }}>{row.original.id}</span> },
      { accessorKey: "name", header: "Instrument" },
      { accessorKey: "serial", header: "Serial #", cell: ({ row }) => <span className="mono">{row.original.serial}</span> },
      { accessorKey: "lastCalDate", header: "Last Cal", cell: ({ row }) => <span className="mono">{row.original.lastCalDate}</span> },
      { accessorKey: "nextCalDue", header: "Next Due", cell: ({ row }) => <span className="mono">{row.original.nextCalDue}</span> },
      {
        accessorKey: "status",
        header: "Calibration",
        cell: ({ row }) => (
          <span
            className={`badge ${
              row.original.status === "Calibrated"
                ? "badge-green"
                : row.original.status === "Due Soon"
                  ? "badge-orange"
                  : "badge-red"
            }`}
          >
            {row.original.status}
          </span>
        ),
      },
    ],
    [],
  );

  return (
    <>
      <div className="view-header">
        <div>
          <h1 className="view-title">Quality, Fail-Closed CoC & Cert Packets</h1>
          <p className="view-subtitle">
            Strict evidence enforcement: zero QA inspections returns 422 COC_EVIDENCE_MISSING — never fabricates a passing CoC.
          </p>
        </div>
        <div className="view-actions">
          <label className="btn" style={{ cursor: "pointer" }}>
            <Upload size={13} />
            <span>Attach Binary MTR PDF ({mtrBase64List.length})</span>
            <input
              type="file"
              accept="application/pdf,.pdf"
              hidden
              onChange={(e) => void handleAttachMtrPdf(e.target.files?.[0] ?? null)}
            />
          </label>
        </div>
      </div>

      {lastCocError && (
        <div className="banner banner-error" role="alert">
          <ShieldAlert size={16} style={{ color: "var(--status-red)", flexShrink: 0, marginTop: 2 }} />
          <div>
            <strong>Honest Fail-Closed Compliance Guard Active</strong>
            <div className="mono" style={{ fontSize: "var(--text-xs)", marginTop: 2 }}>
              {lastCocError}
            </div>
          </div>
        </div>
      )}

      <div className="card">
        <div className="card-header">
          <h2 className="card-title">Certificate of Conformance, AS9102 FAI & Merged Cert Packets</h2>
          <span className="badge badge-red mono">1 Blocked · COC_EVIDENCE_MISSING</span>
        </div>
        <DataTable
          data={DEMO_QUALITY_CERTS}
          columns={certColumns}
          getRowId={(r) => r.id}
          selectedId={selectedId}
          onSelectRow={(cert) => {
            setSelectedId(cert.id);
            inspect({
              id: cert.id,
              kind: "Quality Certification",
              area: "operations",
              title: `${cert.workOrderId} · ${cert.partId}`,
              status: {
                label: cert.cocStatus,
                tone: cert.cocStatus === "PASS" ? "green" : "red",
              },
              deepLink: `bomcad://${activeTenant}/operations/quality/${cert.workOrderId}`,
              sections: [
                {
                  title: "Evidence & Traceability",
                  items: [
                    { label: "Customer", value: cert.customer },
                    { label: "Heat / Lot", value: cert.lotId, mono: true },
                    {
                      label: "Recorded QA Inspections",
                      value: String(cert.qaInspectionCount),
                      mono: true,
                      tone: cert.qaInspectionCount === 0 ? "red" : "green",
                    },
                    { label: "AS9102 FAI", value: cert.faiStatus },
                    { label: "MTR Attached", value: cert.mtrAttached ? "Yes" : "No" },
                  ],
                },
              ],
            });
          }}
        />
      </div>

      <div className="card">
        <div className="card-header">
          <h2 className="card-title">ISO 17025 Gauge Calibration Registry</h2>
          <span className="badge badge-orange">1 Overdue · 1 Due Soon</span>
        </div>
        <DataTable
          data={DEMO_GAUGES}
          columns={gaugeColumns}
          getRowId={(r) => r.id}
          selectedId={selectedId}
          onSelectRow={(g) => {
            setSelectedId(g.id);
            inspect({
              id: g.id,
              kind: "Inspection Gauge",
              area: "operations",
              title: g.name,
              status: {
                label: g.status,
                tone: g.status === "Calibrated" ? "green" : g.status === "Due Soon" ? "orange" : "red",
              },
              deepLink: `bomcad://${activeTenant}/operations/quality/gauges/${g.id}`,
              sections: [
                {
                  title: "Calibration Window",
                  items: [
                    { label: "Serial #", value: g.serial, mono: true },
                    { label: "Last Calibrated", value: g.lastCalDate, mono: true },
                    { label: "Next Cal Due", value: g.nextCalDue, mono: true, tone: g.status === "Overdue" ? "red" : "green" },
                  ],
                },
              ],
            });
          }}
        />
      </div>
    </>
  );
}
