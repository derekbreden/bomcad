import { useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import type { ColumnDef } from "@tanstack/react-table";
import {
  AlertOctagon,
  ClipboardCheck,
  Download,
  FileCheck2,
  Gauge,
  Plus,
  Ruler,
  ShieldAlert,
  ShieldCheck,
  Trash2,
  Upload,
} from "lucide-react";
import { DataTable } from "../../components/DataTable";
import { DrawerModal } from "../../components/DrawerModal";
import { BomcadApiError, bomcadApi } from "../../api/client";
import { useQueryErrorToast } from "../../api/useQueryErrorToast";
import {
  DEMO_GAUGES,
  DEMO_QUALITY_CERTS,
  type DemoGauge,
  type DemoQualityCert,
} from "../../data/demoWorkspace";
import { fileToBase64, parseDecimal, todayIsoDate, triggerBlobDownload } from "../../lib/format";
import { useAppState } from "../../state/AppStateContext";
import type {
  QualityCharacteristicDto,
  QualityGaugeDto,
  QualityInspectionDto,
  QualityNcrDto,
  QualityPlanDto,
  WorkOrderRecord,
} from "../../types/domain";

interface QualityCertRow {
  id: string;
  workOrderId: string;
  partId: string;
  revision: string;
  lotId: string;
  customer: string;
  qaInspectionCount: number;
  measurementCount: number;
  cocStatus: "PASS" | "COC_EVIDENCE_MISSING";
  faiStatus: string;
  mtrAttached: boolean;
}

interface GaugeRow {
  id: string;
  name: string;
  serial: string;
  lastCalDate: string;
  nextCalDue: string;
  status: "Calibrated" | "Due Soon" | "Overdue";
}

function addDaysIso(iso: string, days: number): string {
  const d = /^\d{4}-\d{2}-\d{2}$/.test(iso) ? new Date(`${iso}T00:00:00Z`) : new Date();
  d.setUTCDate(d.getUTCDate() + days);
  return d.toISOString().slice(0, 10);
}

function normalizeGaugeStatus(rawStatus: string | undefined, calDue: string): GaugeRow["status"] {
  const today = todayIsoDate();
  if (calDue && calDue < today) return "Overdue";
  const lower = (rawStatus ?? "").toLowerCase();
  if (lower.includes("overdue") || lower.includes("expired") || lower.includes("out")) return "Overdue";
  if (lower.includes("due")) return "Due Soon";
  if (calDue && calDue <= addDaysIso(today, 30)) return "Due Soon";
  return "Calibrated";
}

function mapDemoCerts(rows: DemoQualityCert[]): QualityCertRow[] {
  return rows.map((r) => ({
    id: r.id,
    workOrderId: r.workOrderId,
    partId: r.partId,
    revision: "A",
    lotId: r.lotId,
    customer: r.customer,
    qaInspectionCount: r.qaInspectionCount,
    measurementCount: r.qaInspectionCount,
    cocStatus: r.cocStatus,
    faiStatus: r.faiStatus,
    mtrAttached: r.mtrAttached,
  }));
}

function mapDemoGauges(rows: DemoGauge[]): GaugeRow[] {
  return rows.map((g) => ({ ...g }));
}

function mapLiveGauges(rows: QualityGaugeDto[]): GaugeRow[] {
  return rows.map((g) => ({
    id: g.gauge_id,
    name: g.name,
    serial: g.serial_no,
    lastCalDate: g.calibrated_on,
    nextCalDue: g.calibration_due,
    status: normalizeGaugeStatus(g.status, g.calibration_due),
  }));
}

export function QualityCertsView() {
  const {
    activeTenant,
    activeTenantObj,
    authUser,
    isLiveServerConnected,
    liveAuthenticated,
    inspect,
    pushToast,
    reportApiError,
  } = useAppState();
  const queryClient = useQueryClient();
  const activeCompany = activeTenantObj?.companies?.[0] ?? "US01";

  const [selectedId, setSelectedId] = useState<string>(DEMO_QUALITY_CERTS[1].id);
  const [mtrBase64List, setMtrBase64List] = useState<Array<{ name: string; size: number; b64: string }>>([]);
  const [lastCocError, setLastCocError] = useState<string | null>(() =>
    isLiveServerConnected
      ? null
      : "WO-8824 (PRT-SHF-405) requires physical QA inspection measurements before a Certificate of Conformance can be released.",
  );

  // Drawer 1: Register / Calibrate Gauge (`POST /quality/gauges` or `PUT /quality/gauges/{id}`)
  const [gaugeDrawerOpen, setGaugeDrawerOpen] = useState(false);
  const [editingGaugeId, setEditingGaugeId] = useState<string | null>(null);
  const [gaugeIdInput, setGaugeIdInput] = useState("GAUGE-MIC-01");
  const [gaugeName, setGaugeName] = useState("Mitutoyo 0-1 in Digital Micrometer");
  const [gaugeSerial, setGaugeSerial] = useState("MIT-293-88412");
  const [gaugeCalOn, setGaugeCalOn] = useState(todayIsoDate);
  const [gaugeCalDue, setGaugeCalDue] = useState(() => addDaysIso(todayIsoDate(), 365));
  const [submittingGauge, setSubmittingGauge] = useState(false);

  // Drawer 2: Create Inspection Plan (`POST /quality/plans`)
  const [planDrawerOpen, setPlanDrawerOpen] = useState(false);
  const [planIdInput, setPlanIdInput] = useState("PLAN-001");
  const [planPartId, setPlanPartId] = useState("");
  const [planRevision, setPlanRevision] = useState("A");
  const [planStage, setPlanStage] = useState("final");
  const [planChars, setPlanChars] = useState<QualityCharacteristicDto[]>([
    { id: "B1", label: "Main Bore Diameter", nominal_mm: "25.000", tol_plus_mm: "0.025", tol_minus_mm: "0.025" },
    { id: "B2", label: "Overall Length", nominal_mm: "100.000", tol_plus_mm: "0.050", tol_minus_mm: "0.050" },
  ]);
  const [submittingPlan, setSubmittingPlan] = useState(false);

  // Drawer 3: Record Physical Inspection Measurement (`POST /quality/inspections`)
  const [inspDrawerOpen, setInspDrawerOpen] = useState(false);
  const [inspWoId, setInspWoId] = useState("");
  const [inspPartId, setInspPartId] = useState("");
  const [inspPlanId, setInspPlanId] = useState("");
  const [inspSerialNo, setInspSerialNo] = useState("SN-0001");
  const [inspInspectorId, setInspInspectorId] = useState(authUser?.display_name || "QA-Inspector");
  const [inspDate, setInspDate] = useState(todayIsoDate);
  const [inspMeasurements, setInspMeasurements] = useState<
    Array<{ characteristic_id: string; label: string; nominal: string; tolPlus: string; tolMinus: string; gauge_id: string; measured_value: string; unit: string }>
  >([
    {
      characteristic_id: "B1",
      label: "Main Bore Diameter",
      nominal: "25.000",
      tolPlus: "0.025",
      tolMinus: "0.025",
      gauge_id: "",
      measured_value: "25.004",
      unit: "mm",
    },
  ]);
  const [submittingInsp, setSubmittingInsp] = useState(false);

  // Drawer 4: Open NCR (`POST /quality/ncrs`)
  const [ncrDrawerOpen, setNcrDrawerOpen] = useState(false);
  const [ncrWoId, setNcrWoId] = useState("");
  const [ncrPartId, setNcrPartId] = useState("");
  const [ncrSeverity, setNcrSeverity] = useState<"minor" | "major" | "critical">("major");
  const [ncrDescription, setNcrDescription] = useState("");
  const [submittingNcr, setSubmittingNcr] = useState(false);

  // Live Queries
  const gaugesQuery = useQuery({
    queryKey: ["quality-gauges", activeTenant],
    queryFn: () => bomcadApi.listQualityGauges(activeTenant, { company: activeCompany }),
    enabled: liveAuthenticated,
    retry: false,
  });

  const plansQuery = useQuery({
    queryKey: ["quality-plans", activeTenant],
    queryFn: () => bomcadApi.listQualityPlans(activeTenant, { company: activeCompany }),
    enabled: liveAuthenticated,
    retry: false,
  });

  const inspectionsQuery = useQuery({
    queryKey: ["quality-inspections", activeTenant],
    queryFn: () => bomcadApi.listQualityInspections(activeTenant, { company: activeCompany }),
    enabled: liveAuthenticated,
    retry: false,
  });

  const ncrsQuery = useQuery({
    queryKey: ["quality-ncrs", activeTenant],
    queryFn: () => bomcadApi.listQualityNcrs(activeTenant, { company: activeCompany }),
    enabled: liveAuthenticated,
    retry: false,
  });

  const workOrdersQuery = useQuery({
    queryKey: ["master-work-orders", activeTenant],
    queryFn: () =>
      bomcadApi.listMaster<WorkOrderRecord>(activeTenant, "work-orders", {
        company: activeCompany,
      }),
    enabled: liveAuthenticated,
    retry: false,
  });

  useQueryErrorToast("Quality gauges query", gaugesQuery.error, liveAuthenticated);
  useQueryErrorToast("Quality inspections query", inspectionsQuery.error, liveAuthenticated);

  const livePlans: QualityPlanDto[] = plansQuery.data?.plans ?? [];
  const liveInspections: QualityInspectionDto[] = inspectionsQuery.data?.inspections ?? [];
  const liveNcrs: QualityNcrDto[] = ncrsQuery.data?.ncrs ?? [];
  const liveWorkOrders: WorkOrderRecord[] = useMemo(
    () => (workOrdersQuery.data?.items ?? []).map((item) => item.data),
    [workOrdersQuery.data],
  );

  const gaugeRows = useMemo<GaugeRow[]>(() => {
    if (!isLiveServerConnected) return mapDemoGauges(DEMO_GAUGES);
    return mapLiveGauges(gaugesQuery.data?.gauges ?? []);
  }, [isLiveServerConnected, gaugesQuery.data]);

  const certRows = useMemo<QualityCertRow[]>(() => {
    if (!isLiveServerConnected) return mapDemoCerts(DEMO_QUALITY_CERTS);
    const byWo = new Map<string, QualityInspectionDto[]>();
    for (const ins of liveInspections) {
      const list = byWo.get(ins.work_order_id) ?? [];
      list.push(ins);
      byWo.set(ins.work_order_id, list);
    }

    const rows: QualityCertRow[] = liveWorkOrders.map((wo) => {
      const matching = byWo.get(wo.id) ?? [];
      const measurementCount = matching.reduce((acc, ins) => acc + (ins.measurements?.length ?? 0), 0);
      const anyFailed = matching.some(
        (ins) =>
          ins.passed === false || (ins.measurements ?? []).some((m) => m.passed === false),
      );
      const passed = measurementCount > 0 && !anyFailed;
      return {
        id: `CERT-${wo.id}`,
        workOrderId: wo.id,
        partId: wo.item_id,
        revision: wo.revision || "A",
        lotId: wo.sales_order_id ?? wo.wbs_id ?? wo.id,
        customer: wo.sales_order_id ? `SO ${wo.sales_order_id}` : activeCompany,
        qaInspectionCount: matching.length,
        measurementCount,
        cocStatus: passed ? "PASS" : "COC_EVIDENCE_MISSING",
        faiStatus:
          measurementCount > 0
            ? anyFailed
              ? "Out of Tolerance"
              : `${measurementCount} Dim(s) Verified`
            : "Pending Measurements",
        mtrAttached: mtrBase64List.length > 0,
      };
    });

    // Also include inspections logged against a work order ID not yet in master work-orders
    const seenWos = new Set(liveWorkOrders.map((w) => w.id));
    for (const [woId, matching] of byWo.entries()) {
      if (seenWos.has(woId)) continue;
      const first = matching[0];
      const measurementCount = matching.reduce((acc, ins) => acc + (ins.measurements?.length ?? 0), 0);
      const anyFailed = matching.some(
        (ins) =>
          ins.passed === false || (ins.measurements ?? []).some((m) => m.passed === false),
      );
      rows.push({
        id: `CERT-${woId}`,
        workOrderId: woId,
        partId: first.part_id,
        revision: "A",
        lotId: first.serial_no ?? woId,
        customer: activeCompany,
        qaInspectionCount: matching.length,
        measurementCount,
        cocStatus: measurementCount > 0 && !anyFailed ? "PASS" : "COC_EVIDENCE_MISSING",
        faiStatus: measurementCount > 0 ? `${measurementCount} Dim(s) Verified` : "Pending Measurements",
        mtrAttached: mtrBase64List.length > 0,
      });
    }

    return rows;
  }, [isLiveServerConnected, liveWorkOrders, liveInspections, activeCompany, mtrBase64List.length]);

  const blockedCertCount = useMemo(
    () => certRows.filter((c) => c.cocStatus !== "PASS").length,
    [certRows],
  );
  const overdueGaugeCount = useMemo(
    () => gaugeRows.filter((g) => g.status === "Overdue").length,
    [gaugeRows],
  );
  const dueSoonGaugeCount = useMemo(
    () => gaugeRows.filter((g) => g.status === "Due Soon").length,
    [gaugeRows],
  );

  const handleAttachMtrPdf = async (file: File | null) => {
    if (!file) return;
    const b64 = await fileToBase64(file);
    const sizeLabel = file.size < 1024 ? `${file.size} B` : `${(file.size / 1024).toFixed(1)} KB`;
    setMtrBase64List((prev) => [...prev, { name: file.name, size: file.size, b64 }]);
    pushToast({
      tone: "ok",
      title: `Attached MTR PDF: ${file.name}`,
      detail: `${sizeLabel} — ready for merged cert packets.`,
    });
  };

  const openInspectionDrawerForWo = (woId?: string, partId?: string) => {
    const targetWo = woId ?? liveWorkOrders[0]?.id ?? "WO-0001";
    const woRec = liveWorkOrders.find((w) => w.id === targetWo);
    const targetPart = partId ?? woRec?.item_id ?? livePlans[0]?.part_id ?? "";
    const matchingPlan = livePlans.find((p) => p.part_id === targetPart) ?? livePlans[0];
    const calibratedGauge = gaugeRows.find((g) => g.status !== "Overdue") ?? gaugeRows[0];

    setInspWoId(targetWo);
    setInspPartId(targetPart);
    setInspPlanId(matchingPlan?.plan_id ?? "");
    if (matchingPlan && matchingPlan.characteristics.length > 0) {
      setInspMeasurements(
        matchingPlan.characteristics.map((c) => ({
          characteristic_id: c.id,
          label: c.label,
          nominal: String(c.nominal_mm),
          tolPlus: String(c.tol_plus_mm),
          tolMinus: String(c.tol_minus_mm),
          gauge_id: calibratedGauge?.id ?? "",
          measured_value: String(c.nominal_mm),
          unit: "mm",
        })),
      );
    } else {
      setInspMeasurements([
        {
          characteristic_id: "B1",
          label: "Critical Dimension",
          nominal: "25.000",
          tolPlus: "0.025",
          tolMinus: "0.025",
          gauge_id: calibratedGauge?.id ?? "",
          measured_value: "25.000",
          unit: "mm",
        },
      ]);
    }
    setInspDrawerOpen(true);
  };

  const handleSaveGauge = async (e: React.FormEvent) => {
    e.preventDefault();
    const gid = gaugeIdInput.trim();
    if (!gid || !gaugeName.trim() || !gaugeSerial.trim()) {
      pushToast({ tone: "error", title: "Gauge ID, name, and serial number are required" });
      return;
    }
    const status = gaugeCalDue < todayIsoDate() ? "overdue" : "calibrated";
    if (!isLiveServerConnected) {
      pushToast({ tone: "info", title: `Preview gauge ${gid} staged` });
      setGaugeDrawerOpen(false);
      return;
    }
    setSubmittingGauge(true);
    try {
      if (editingGaugeId) {
        await bomcadApi.updateQualityGauge(activeTenant, editingGaugeId, {
          name: gaugeName.trim(),
          serial_no: gaugeSerial.trim(),
          calibrated_on: gaugeCalOn,
          calibration_due: gaugeCalDue,
          status,
        });
        pushToast({ tone: "ok", title: `Recalibrated gauge ${editingGaugeId} (due ${gaugeCalDue})` });
      } else {
        await bomcadApi.createQualityGauge(activeTenant, {
          gauge_id: gid,
          name: gaugeName.trim(),
          serial_no: gaugeSerial.trim(),
          calibrated_on: gaugeCalOn,
          calibration_due: gaugeCalDue,
          status,
        });
        pushToast({ tone: "ok", title: `Registered calibrated gauge ${gid}` });
      }
      await queryClient.invalidateQueries({ queryKey: ["quality-gauges", activeTenant] });
      setGaugeDrawerOpen(false);
      setEditingGaugeId(null);
    } catch (err) {
      reportApiError("Save inspection gauge", err);
    } finally {
      setSubmittingGauge(false);
    }
  };

  const handleCreatePlan = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!planIdInput.trim() || !planPartId.trim() || planChars.length === 0) {
      pushToast({ tone: "error", title: "Plan ID, Part ID, and at least one characteristic are required" });
      return;
    }
    if (!isLiveServerConnected) {
      pushToast({ tone: "info", title: `Preview inspection plan ${planIdInput} staged` });
      setPlanDrawerOpen(false);
      return;
    }
    setSubmittingPlan(true);
    try {
      await bomcadApi.createQualityPlan(activeTenant, {
        plan_id: planIdInput.trim(),
        part_id: planPartId.trim(),
        revision: planRevision.trim() || "A",
        stage: planStage,
        characteristics: planChars.map((c) => ({
          id: c.id.trim(),
          label: c.label.trim(),
          nominal_mm: String(c.nominal_mm),
          tol_plus_mm: String(c.tol_plus_mm),
          tol_minus_mm: String(c.tol_minus_mm),
        })),
      });
      await queryClient.invalidateQueries({ queryKey: ["quality-plans", activeTenant] });
      pushToast({
        tone: "ok",
        title: `Created inspection plan ${planIdInput.trim()}`,
        detail: `${planChars.length} ballooned characteristic(s) on ${planPartId.trim()} Rev ${planRevision}.`,
      });
      setPlanDrawerOpen(false);
    } catch (err) {
      reportApiError("Create inspection plan", err);
    } finally {
      setSubmittingPlan(false);
    }
  };

  const handleRecordInspection = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!inspWoId.trim() || !inspPartId.trim() || inspMeasurements.length === 0) {
      pushToast({ tone: "error", title: "Work Order ID, Part ID, and at least one measurement are required" });
      return;
    }
    const missingGauge = inspMeasurements.some((m) => !m.gauge_id.trim());
    if (missingGauge) {
      pushToast({ tone: "error", title: "Select a calibrated gauge for every physical measurement" });
      return;
    }
    const usedExpiredGauge = inspMeasurements.find((m) => {
      const g = gaugeRows.find((gr) => gr.id === m.gauge_id);
      return g?.status === "Overdue";
    });
    if (usedExpiredGauge) {
      pushToast({
        tone: "error",
        title: `Gauge ${usedExpiredGauge.gauge_id} calibration is OVERDUE`,
        detail: "Recalibrate gauge or select an in-calibration instrument before logging measurements.",
      });
      return;
    }
    if (!isLiveServerConnected) {
      pushToast({ tone: "info", title: `Preview physical inspection logged for ${inspWoId}` });
      setInspDrawerOpen(false);
      return;
    }
    setSubmittingInsp(true);
    try {
      await bomcadApi.createQualityInspection(activeTenant, {
        plan_id: inspPlanId.trim() || "PLAN-ADHOC",
        work_order_id: inspWoId.trim(),
        part_id: inspPartId.trim(),
        serial_no: inspSerialNo.trim() || undefined,
        inspector_id: inspInspectorId.trim() || "QA-Inspector",
        inspected_at: inspDate || todayIsoDate(),
        measurements: inspMeasurements.map((m) => ({
          characteristic_id: m.characteristic_id.trim(),
          gauge_id: m.gauge_id.trim(),
          measured_value: String(m.measured_value),
          unit: m.unit || "mm",
        })),
      });
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["quality-inspections", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["overview", activeTenant] }),
      ]);
      setLastCocError(null);
      pushToast({
        tone: "ok",
        title: `Logged ${inspMeasurements.length} physical measurement(s) on ${inspWoId.trim()}`,
        detail: "CoC evidence gate satisfied — signed CoC & Cert Packet PDFs unlocked.",
      });
      setInspDrawerOpen(false);
    } catch (err) {
      reportApiError(`Record inspection for ${inspWoId}`, err);
    } finally {
      setSubmittingInsp(false);
    }
  };

  const handleCreateNcr = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!ncrPartId.trim() || !ncrDescription.trim()) {
      pushToast({ tone: "error", title: "Part ID and non-conformance description are required" });
      return;
    }
    if (!isLiveServerConnected) {
      pushToast({ tone: "info", title: `Preview NCR logged for ${ncrPartId}` });
      setNcrDrawerOpen(false);
      return;
    }
    setSubmittingNcr(true);
    try {
      const res = await bomcadApi.createQualityNcr(activeTenant, {
        work_order_id: ncrWoId.trim() || undefined,
        part_id: ncrPartId.trim(),
        severity: ncrSeverity,
        description: ncrDescription.trim(),
      });
      await queryClient.invalidateQueries({ queryKey: ["quality-ncrs", activeTenant] });
      pushToast({
        tone: "ok",
        title: `Logged NCR ${res.ncr?.ncr_id ?? ""}`,
        detail: `${ncrSeverity.toUpperCase()} non-conformance recorded on ${ncrPartId.trim()}.`,
      });
      setNcrDrawerOpen(false);
      setNcrDescription("");
    } catch (err) {
      reportApiError("Create NCR", err);
    } finally {
      setSubmittingNcr(false);
    }
  };

  // Hydrated live PDF downloads (`GET /ops/work-orders/{id}/{fai,coc,cert-packet}.pdf`)
  const handleDownloadFai = async (cert: QualityCertRow) => {
    if (!isLiveServerConnected) {
      pushToast({
        tone: "info",
        title: `AS9102 FAI PDF requested for ${cert.workOrderId}`,
        detail: "Local Studio Preview — connect live server to stream binary PDF.",
      });
      return;
    }
    try {
      const res = await bomcadApi.downloadWorkOrderFaiPdf(activeTenant, cert.workOrderId, {
        company: activeCompany,
      });
      triggerBlobDownload(res.blob, res.filename);
      pushToast({ tone: "ok", title: `Downloaded AS9102 FAI (${res.filename})` });
    } catch (err) {
      reportApiError(`AS9102 FAI for ${cert.workOrderId}`, err);
    }
  };

  const handleDownloadCoc = async (cert: QualityCertRow) => {
    if (!isLiveServerConnected) {
      if (cert.cocStatus === "COC_EVIDENCE_MISSING" || cert.measurementCount === 0) {
        const msg = `Cannot generate CoC for ${cert.workOrderId} until at least one physical QA inspection is recorded.`;
        setLastCocError(msg);
        pushToast({ tone: "error", title: "Inspection Required", detail: msg });
        return;
      }
      pushToast({
        tone: "info",
        title: `Certificate of Conformance ready for ${cert.workOrderId}`,
        detail: "Preview mode — connect a live workspace to download the signed PDF.",
      });
      return;
    }
    try {
      const res = await bomcadApi.downloadWorkOrderCocPdf(activeTenant, cert.workOrderId, {
        company: activeCompany,
      });
      setLastCocError(null);
      triggerBlobDownload(res.blob, res.filename);
      pushToast({ tone: "ok", title: `Downloaded signed CoC PDF (${res.filename})` });
    } catch (err) {
      if (err instanceof BomcadApiError && (err.code === "COC_EVIDENCE_MISSING" || err.status === 422)) {
        const msg = `Inspection required: ${err.message}`;
        setLastCocError(msg);
        pushToast({ tone: "error", title: "Inspection Required", detail: err.message });
      } else {
        reportApiError(`CoC PDF for ${cert.workOrderId}`, err);
      }
    }
  };

  const handleDownloadCertPacket = async (cert: QualityCertRow) => {
    if (!isLiveServerConnected) {
      if (cert.cocStatus === "COC_EVIDENCE_MISSING" || cert.measurementCount === 0) {
        const msg = `Cannot generate a Cert Packet for ${cert.workOrderId} until at least one physical QA inspection is recorded.`;
        setLastCocError(msg);
        pushToast({ tone: "error", title: "Inspection Required", detail: msg });
        return;
      }
      pushToast({
        tone: "info",
        title: `Merged Cert Packet prepared for ${cert.workOrderId}`,
        detail: `${mtrBase64List.length} MTR PDF(s) included.`,
      });
      return;
    }

    try {
      const res = await bomcadApi.downloadWorkOrderCertPacketPdf(activeTenant, cert.workOrderId, {
        company: activeCompany,
      });
      setLastCocError(null);
      triggerBlobDownload(res.blob, res.filename);
      pushToast({ tone: "ok", title: `Downloaded Merged Cert Packet (${res.filename})` });
    } catch (err) {
      if (err instanceof BomcadApiError && (err.code === "COC_EVIDENCE_MISSING" || err.status === 422)) {
        const msg = `Inspection required: ${err.message}`;
        setLastCocError(msg);
        pushToast({ tone: "error", title: "Inspection Required", detail: err.message });
      } else {
        reportApiError(`Cert Packet for ${cert.workOrderId}`, err);
      }
    }
  };

  const certColumns = useMemo<ColumnDef<QualityCertRow, unknown>[]>(
    () => [
      {
        accessorKey: "workOrderId",
        header: "Work Order",
        cell: ({ row }) => (
          <span className="mono" style={{ fontWeight: 700, whiteSpace: "nowrap" }}>
            {row.original.workOrderId}
          </span>
        ),
      },
      {
        accessorKey: "partId",
        header: "Part",
        cell: ({ row }) => (
          <span className="mono" style={{ whiteSpace: "nowrap" }}>
            {row.original.partId}
          </span>
        ),
      },
      {
        accessorKey: "lotId",
        header: "Lot",
        cell: ({ row }) => (
          <span
            className="mono"
            style={{
              display: "inline-block",
              maxWidth: 112,
              overflow: "hidden",
              textOverflow: "ellipsis",
              whiteSpace: "nowrap",
              verticalAlign: "bottom",
            }}
            title={row.original.lotId}
          >
            {row.original.lotId}
          </span>
        ),
      },
      {
        accessorKey: "measurementCount",
        header: "QA",
        meta: { align: "right" },
        cell: ({ row }) => (
          <span
            className="mono num"
            style={{
              fontWeight: 700,
              color: row.original.measurementCount === 0 ? "var(--status-red)" : "var(--status-green)",
            }}
          >
            {row.original.measurementCount}
          </span>
        ),
      },
      {
        accessorKey: "cocStatus",
        header: "CoC Status",
        cell: ({ row }) =>
          row.original.cocStatus === "PASS" ? (
            <span className="badge badge-green" data-testid="coc-pass-verified-badge">
              <ShieldCheck size={11} />
              <span>Verified</span>
            </span>
          ) : (
            <span
              className="badge badge-red"
              data-testid="coc-evidence-missing-badge"
              data-status="COC_EVIDENCE_MISSING"
              title="COC_EVIDENCE_MISSING — physical QA measurements required"
            >
              <ShieldAlert size={11} />
              <span>Inspection Required</span>
            </span>
          ),
      },
      { accessorKey: "faiStatus", header: "FAI" },
      {
        id: "actions",
        header: "Exports",
        meta: { align: "right" },
        cell: ({ row }) => (
          <div
            style={{ display: "inline-flex", gap: 4, flexWrap: "wrap", justifyContent: "flex-end" }}
            onClick={(e) => e.stopPropagation()}
          >
            {isLiveServerConnected && (
              <button
                type="button"
                className="btn"
                style={{ padding: "3px 7px", fontSize: "var(--text-xs)" }}
                onClick={() => openInspectionDrawerForWo(row.original.workOrderId, row.original.partId)}
              >
                <Ruler size={11} />
                <span>Meas.</span>
              </button>
            )}
            <button
              type="button"
              className="btn"
              style={{ padding: "3px 7px", fontSize: "var(--text-xs)" }}
              onClick={() => void handleDownloadFai(row.original)}
            >
              <Download size={11} />
              <span>FAI</span>
            </button>
            <button
              type="button"
              className="btn"
              style={{ padding: "3px 7px", fontSize: "var(--text-xs)" }}
              onClick={() => void handleDownloadCoc(row.original)}
            >
              <ShieldCheck size={11} />
              <span>CoC</span>
            </button>
            <button
              type="button"
              className={`btn ${row.original.cocStatus === "PASS" ? "btn-primary" : ""}`}
              style={{ padding: "3px 7px", fontSize: "var(--text-xs)" }}
              onClick={() => void handleDownloadCertPacket(row.original)}
            >
              <FileCheck2 size={11} />
              <span>Packet</span>
            </button>
          </div>
        ),
      },
    ],
    [mtrBase64List, isLiveServerConnected, activeTenant, activeCompany, liveWorkOrders, livePlans, gaugeRows],
  );

  const gaugeColumns = useMemo<ColumnDef<GaugeRow, unknown>[]>(
    () => [
      {
        accessorKey: "id",
        header: "Gauge ID",
        cell: ({ row }) => (
          <span className="mono" style={{ fontWeight: 700 }}>
            {row.original.id}
          </span>
        ),
      },
      { accessorKey: "name", header: "Instrument" },
      {
        accessorKey: "serial",
        header: "Serial #",
        cell: ({ row }) => <span className="mono">{row.original.serial}</span>,
      },
      {
        accessorKey: "lastCalDate",
        header: "Last Cal",
        cell: ({ row }) => <span className="mono" style={{ whiteSpace: "nowrap" }}>{row.original.lastCalDate}</span>,
      },
      {
        accessorKey: "nextCalDue",
        header: "Next Due",
        cell: ({ row }) => <span className="mono" style={{ whiteSpace: "nowrap" }}>{row.original.nextCalDue}</span>,
      },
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
      ...(isLiveServerConnected
        ? [
            {
              id: "recal",
              header: "Action",
              meta: { align: "right" as const },
              cell: ({ row }: { row: { original: GaugeRow } }) => (
                <button
                  type="button"
                  className="btn"
                  onClick={(e) => {
                    e.stopPropagation();
                    const g = row.original;
                    setEditingGaugeId(g.id);
                    setGaugeIdInput(g.id);
                    setGaugeName(g.name);
                    setGaugeSerial(g.serial);
                    setGaugeCalOn(todayIsoDate());
                    setGaugeCalDue(addDaysIso(todayIsoDate(), 365));
                    setGaugeDrawerOpen(true);
                  }}
                >
                  Recalibrate
                </button>
              ),
            },
          ]
        : []),
    ],
    [isLiveServerConnected],
  );

  return (
    <>
      <div className="view-header">
        <div>
          <h1 className="view-title">Quality, CoC &amp; Cert Packets</h1>
          <p className="view-subtitle">
            Certificates of Conformance remain locked until calibrated gauges, inspection plans, and physical measurements are recorded.
          </p>
        </div>
        <div className="view-actions" style={{ flexWrap: "wrap" }}>
          <button
            type="button"
            className="btn btn-primary"
            data-testid="log-inspection-btn"
            onClick={() => openInspectionDrawerForWo()}
          >
            <Ruler size={13} />
            <span>Log Measurement</span>
          </button>
          <button
            type="button"
            className="btn"
            data-testid="register-gauge-btn"
            onClick={() => {
              setEditingGaugeId(null);
              setGaugeIdInput(`GAUGE-${(gaugeRows.length + 1).toString().padStart(2, "0")}`);
              setGaugeDrawerOpen(true);
            }}
          >
            <Gauge size={13} />
            <span>Register Gauge</span>
          </button>
          <button
            type="button"
            className="btn"
            data-testid="create-plan-btn"
            onClick={() => {
              if (!planPartId && liveWorkOrders[0]) setPlanPartId(liveWorkOrders[0].item_id);
              setPlanDrawerOpen(true);
            }}
          >
            <ClipboardCheck size={13} />
            <span>New Inspection Plan</span>
          </button>
          <button
            type="button"
            className="btn"
            data-testid="create-ncr-btn"
            onClick={() => {
              if (!ncrWoId && liveWorkOrders[0]) {
                setNcrWoId(liveWorkOrders[0].id);
                setNcrPartId(liveWorkOrders[0].item_id);
              }
              setNcrDrawerOpen(true);
            }}
          >
            <AlertOctagon size={13} />
            <span>Log NCR</span>
          </button>
          <label className="btn" style={{ cursor: "pointer" }}>
            <Upload size={13} />
            <span>Attach MTR PDF ({mtrBase64List.length})</span>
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
            <strong>Inspection Evidence Required</strong>
            <div style={{ fontSize: "var(--text-xs)", marginTop: 2 }}>
              {lastCocError}
            </div>
          </div>
        </div>
      )}

      <div className="card">
        <div className="card-header">
          <h2 className="card-title">Certificate of Conformance, AS9102 FAI &amp; Merged Cert Packets</h2>
          {blockedCertCount > 0 ? (
            <span className="badge badge-red" data-status="COC_EVIDENCE_MISSING">
              {blockedCertCount} Locked · Inspection Required
            </span>
          ) : (
            <span className="badge badge-green">
              {certRows.length} Verified · All CoC Eligible
            </span>
          )}
        </div>
        <DataTable
          data={certRows}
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
                label: cert.cocStatus === "PASS" ? "Verified" : "Inspection Required",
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
                      label: "Recorded Physical Measurements",
                      value: String(cert.measurementCount),
                      mono: true,
                      tone: cert.measurementCount === 0 ? "red" : "green",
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
          <span className={`badge ${overdueGaugeCount > 0 ? "badge-red" : dueSoonGaugeCount > 0 ? "badge-orange" : "badge-green"}`}>
            {overdueGaugeCount} Overdue · {dueSoonGaugeCount} Due Soon
          </span>
        </div>
        <DataTable
          data={gaugeRows}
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
                    {
                      label: "Next Cal Due",
                      value: g.nextCalDue,
                      mono: true,
                      tone: g.status === "Overdue" ? "red" : "green",
                    },
                  ],
                },
              ],
            });
          }}
        />
      </div>

      {/* Live Inspection Plans, Recorded Physical Measurements & NCRs */}
      {isLiveServerConnected && (
        <div className="grid-2">
          <div className="card">
            <div className="card-header">
              <h2 className="card-title">
                <ClipboardCheck size={14} />
                <span>Ballooned Inspection Plans ({livePlans.length})</span>
              </h2>
            </div>
            {livePlans.length === 0 ? (
              <div className="card-body" style={{ color: "var(--text-muted)", fontSize: "var(--text-sm)" }}>
                No inspection plans created yet. Click New Inspection Plan to define nominal dimensions and tolerances.
              </div>
            ) : (
              <div className="table-wrap">
                <table className="data-table">
                  <thead>
                    <tr>
                      <th>Plan ID</th>
                      <th>Part / Rev</th>
                      <th>Stage</th>
                      <th className="align-right">Balloons</th>
                    </tr>
                  </thead>
                  <tbody>
                    {livePlans.map((p) => (
                      <tr key={p.plan_id}>
                        <td className="mono" style={{ fontWeight: 700 }}>{p.plan_id}</td>
                        <td className="mono">{p.part_id} Rev {p.revision}</td>
                        <td>
                          <span className="badge badge-teal">
                            {p.stage === "final_fat"
                              ? "Final FAT"
                              : p.stage === "in_process"
                                ? "In-Process"
                                : p.stage === "incoming"
                                  ? "Incoming"
                                  : (p.stage ?? "Final").replace(/_/g, " ")}
                          </span>
                        </td>
                        <td className="align-right mono num">{p.characteristics.length}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            )}
          </div>

          <div className="card">
            <div className="card-header">
              <h2 className="card-title">
                <AlertOctagon size={14} />
                <span>Non-Conformance Reports / NCRs ({liveNcrs.length})</span>
              </h2>
            </div>
            {liveNcrs.length === 0 ? (
              <div className="card-body" style={{ color: "var(--text-muted)", fontSize: "var(--text-sm)" }}>
                Zero open non-conformance reports.
              </div>
            ) : (
              <div className="table-wrap">
                <table className="data-table">
                  <thead>
                    <tr>
                      <th>NCR ID</th>
                      <th>Part / WO</th>
                      <th>Severity</th>
                      <th>Description</th>
                    </tr>
                  </thead>
                  <tbody>
                    {liveNcrs.map((ncr) => (
                      <tr key={ncr.ncr_id}>
                        <td className="mono" style={{ fontWeight: 700 }}>{ncr.ncr_id}</td>
                        <td className="mono">
                          {ncr.part_id} {ncr.work_order_id ? `(${ncr.work_order_id})` : ""}
                        </td>
                        <td>
                          <span
                            className={`badge ${
                              ncr.severity === "critical"
                                ? "badge-red"
                                : ncr.severity === "major"
                                  ? "badge-orange"
                                  : "badge-amber"
                            }`}
                          >
                            {ncr.severity.toUpperCase()}
                          </span>
                        </td>
                        <td>{ncr.description}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            )}
          </div>
        </div>
      )}

      {/* Drawer 1: Register / Recalibrate Gauge */}
      <DrawerModal
        open={gaugeDrawerOpen}
        onClose={() => {
          setGaugeDrawerOpen(false);
          setEditingGaugeId(null);
        }}
        title={editingGaugeId ? `Recalibrate Gauge ${editingGaugeId}` : "Register ISO 17025 Inspection Gauge"}
        subtitle="Calibrated gauges are required to log physical dimensional measurements and unlock CoCs."
        width="sm"
        testId="quality-gauge-drawer"
        footer={
          <div style={{ display: "flex", gap: 8, justifyContent: "flex-end" }}>
            <button type="button" className="btn" onClick={() => setGaugeDrawerOpen(false)}>
              Cancel
            </button>
            <button
              type="submit"
              form="quality-gauge-form"
              className="btn btn-primary"
              disabled={submittingGauge}
            >
              <Gauge size={13} />
              <span>{submittingGauge ? "Saving…" : editingGaugeId ? "Save Calibration" : "Register Gauge"}</span>
            </button>
          </div>
        }
      >
        <form id="quality-gauge-form" onSubmit={(e) => void handleSaveGauge(e)} className="form-grid">
          <div className="field" style={{ gridColumn: "1 / -1" }}>
            <label htmlFor="gauge-id">Gauge ID</label>
            <input
              id="gauge-id"
              className="input mono"
              required
              disabled={Boolean(editingGaugeId)}
              value={gaugeIdInput}
              onChange={(e) => setGaugeIdInput(e.target.value)}
            />
          </div>
          <div className="field" style={{ gridColumn: "1 / -1" }}>
            <label htmlFor="gauge-name">Instrument Name</label>
            <input
              id="gauge-name"
              className="input"
              required
              value={gaugeName}
              onChange={(e) => setGaugeName(e.target.value)}
              placeholder="e.g. Mitutoyo 0-1 in Micrometer / Zeiss CMM"
            />
          </div>
          <div className="field" style={{ gridColumn: "1 / -1" }}>
            <label htmlFor="gauge-serial">Serial Number</label>
            <input
              id="gauge-serial"
              className="input mono"
              required
              value={gaugeSerial}
              onChange={(e) => setGaugeSerial(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="gauge-cal-on">Calibrated On</label>
            <input
              id="gauge-cal-on"
              type="date"
              className="input mono"
              required
              value={gaugeCalOn}
              onChange={(e) => setGaugeCalOn(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="gauge-cal-due">Calibration Due</label>
            <input
              id="gauge-cal-due"
              type="date"
              className="input mono"
              required
              value={gaugeCalDue}
              onChange={(e) => setGaugeCalDue(e.target.value)}
            />
          </div>
          {gaugeCalDue < todayIsoDate() && (
            <div className="banner banner-error" style={{ gridColumn: "1 / -1" }}>
              Calibration due date is in the past — this gauge will be marked Overdue and blocked from inspection logging.
            </div>
          )}
        </form>
      </DrawerModal>

      {/* Drawer 2: Create Inspection Plan */}
      <DrawerModal
        open={planDrawerOpen}
        onClose={() => setPlanDrawerOpen(false)}
        title="Create Ballooned Inspection Plan"
        subtitle="Defines drawing characteristics, nominals, and bilateral tolerances for AS9102 Form 3."
        width="lg"
        testId="quality-plan-drawer"
        footer={
          <div style={{ display: "flex", gap: 8, justifyContent: "flex-end" }}>
            <button type="button" className="btn" onClick={() => setPlanDrawerOpen(false)}>
              Cancel
            </button>
            <button
              type="submit"
              form="quality-plan-form"
              className="btn btn-primary"
              disabled={submittingPlan}
            >
              <ClipboardCheck size={13} />
              <span>{submittingPlan ? "Creating…" : "Create Inspection Plan"}</span>
            </button>
          </div>
        }
      >
        <form id="quality-plan-form" onSubmit={(e) => void handleCreatePlan(e)} className="form-grid">
          <div className="field">
            <label htmlFor="plan-id">Plan ID</label>
            <input
              id="plan-id"
              className="input mono"
              required
              value={planIdInput}
              onChange={(e) => setPlanIdInput(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="plan-part">Part ID</label>
            <input
              id="plan-part"
              className="input mono"
              required
              value={planPartId}
              onChange={(e) => setPlanPartId(e.target.value)}
              placeholder="e.g. PRT-MNT-401"
            />
          </div>
          <div className="field">
            <label htmlFor="plan-rev">Revision</label>
            <input
              id="plan-rev"
              className="input mono"
              required
              value={planRevision}
              onChange={(e) => setPlanRevision(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="plan-stage">Inspection Stage</label>
            <select
              id="plan-stage"
              className="input"
              value={planStage}
              onChange={(e) => setPlanStage(e.target.value)}
            >
              <option value="receiving">Receiving</option>
              <option value="in_process">In-Process</option>
              <option value="final">Final / FAI</option>
            </select>
          </div>

          <div style={{ gridColumn: "1 / -1", display: "flex", flexDirection: "column", gap: 8 }}>
            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
              <strong style={{ fontSize: "var(--text-sm)" }}>Drawing Characteristics (mm)</strong>
              <button
                type="button"
                className="btn"
                onClick={() =>
                  setPlanChars((prev) => [
                    ...prev,
                    {
                      id: `B${prev.length + 1}`,
                      label: `Feature ${prev.length + 1}`,
                      nominal_mm: "10.000",
                      tol_plus_mm: "0.025",
                      tol_minus_mm: "0.025",
                    },
                  ])
                }
              >
                <Plus size={12} />
                <span>Add Characteristic</span>
              </button>
            </div>
            {planChars.map((ch, idx) => (
              <div
                key={`char-${idx}`}
                style={{ display: "grid", gridTemplateColumns: "repeat(auto-fit, minmax(110px, 1fr))", gap: 6, alignItems: "center" }}
              >
                <input
                  className="input mono"
                  value={ch.id}
                  onChange={(e) =>
                    setPlanChars((prev) => prev.map((r, i) => (i === idx ? { ...r, id: e.target.value } : r)))
                  }
                  aria-label="Balloon ID"
                />
                <input
                  className="input"
                  value={ch.label}
                  onChange={(e) =>
                    setPlanChars((prev) => prev.map((r, i) => (i === idx ? { ...r, label: e.target.value } : r)))
                  }
                  aria-label="Characteristic label"
                />
                <input
                  className="input mono num"
                  value={String(ch.nominal_mm)}
                  onChange={(e) =>
                    setPlanChars((prev) => prev.map((r, i) => (i === idx ? { ...r, nominal_mm: e.target.value } : r)))
                  }
                  aria-label="Nominal mm"
                  title="Nominal (mm)"
                />
                <input
                  className="input mono num"
                  value={String(ch.tol_plus_mm)}
                  onChange={(e) =>
                    setPlanChars((prev) => prev.map((r, i) => (i === idx ? { ...r, tol_plus_mm: e.target.value } : r)))
                  }
                  aria-label="Plus tolerance mm"
                  title="+Tol (mm)"
                />
                <input
                  className="input mono num"
                  value={String(ch.tol_minus_mm)}
                  onChange={(e) =>
                    setPlanChars((prev) => prev.map((r, i) => (i === idx ? { ...r, tol_minus_mm: e.target.value } : r)))
                  }
                  aria-label="Minus tolerance mm"
                  title="-Tol (mm)"
                />
                <button
                  type="button"
                  className="btn-icon"
                  aria-label="Remove characteristic"
                  disabled={planChars.length <= 1}
                  onClick={() => setPlanChars((prev) => prev.filter((_, i) => i !== idx))}
                >
                  <Trash2 size={13} />
                </button>
              </div>
            ))}
          </div>
        </form>
      </DrawerModal>

      {/* Drawer 3: Record Physical Inspection Measurement */}
      <DrawerModal
        open={inspDrawerOpen}
        onClose={() => setInspDrawerOpen(false)}
        title="Record Physical QA Inspection Measurements"
        subtitle="Logs calibrated physical measurements linked to a Work Order — satisfies the fail-closed CoC evidence gate."
        width="lg"
        testId="quality-inspection-drawer"
        footer={
          <div style={{ display: "flex", gap: 8, justifyContent: "flex-end" }}>
            <button type="button" className="btn" onClick={() => setInspDrawerOpen(false)}>
              Cancel
            </button>
            <button
              type="submit"
              form="quality-inspection-form"
              className="btn btn-primary"
              disabled={submittingInsp}
            >
              <ShieldCheck size={13} />
              <span>{submittingInsp ? "Recording…" : "Record Physical Inspection"}</span>
            </button>
          </div>
        }
      >
        <form id="quality-inspection-form" onSubmit={(e) => void handleRecordInspection(e)} className="form-grid">
          <div className="field">
            <label htmlFor="insp-wo">Work Order ID</label>
            <input
              id="insp-wo"
              list="quality-wo-list"
              className="input mono"
              required
              value={inspWoId}
              onChange={(e) => {
                const val = e.target.value;
                setInspWoId(val);
                const found = liveWorkOrders.find((w) => w.id === val);
                if (found) setInspPartId(found.item_id);
              }}
            />
            <datalist id="quality-wo-list">
              {liveWorkOrders.map((w) => (
                <option key={w.id} value={w.id} />
              ))}
            </datalist>
          </div>
          <div className="field">
            <label htmlFor="insp-part">Part ID</label>
            <input
              id="insp-part"
              className="input mono"
              required
              value={inspPartId}
              onChange={(e) => setInspPartId(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="insp-plan">Inspection Plan</label>
            <select
              id="insp-plan"
              className="input mono"
              value={inspPlanId}
              onChange={(e) => {
                const pid = e.target.value;
                setInspPlanId(pid);
                const plan = livePlans.find((p) => p.plan_id === pid);
                const calGauge = gaugeRows.find((g) => g.status !== "Overdue") ?? gaugeRows[0];
                if (plan && plan.characteristics.length > 0) {
                  setInspPartId(plan.part_id);
                  setInspMeasurements(
                    plan.characteristics.map((c) => ({
                      characteristic_id: c.id,
                      label: c.label,
                      nominal: String(c.nominal_mm),
                      tolPlus: String(c.tol_plus_mm),
                      tolMinus: String(c.tol_minus_mm),
                      gauge_id: calGauge?.id ?? "",
                      measured_value: String(c.nominal_mm),
                      unit: "mm",
                    })),
                  );
                }
              }}
            >
              <option value="">Ad-Hoc Dimensional Check</option>
              {livePlans.map((p) => (
                <option key={p.plan_id} value={p.plan_id}>
                  {p.plan_id} ({p.part_id} Rev {p.revision})
                </option>
              ))}
            </select>
          </div>
          <div className="field">
            <label htmlFor="insp-serial">Serial / Sample #</label>
            <input
              id="insp-serial"
              className="input mono"
              value={inspSerialNo}
              onChange={(e) => setInspSerialNo(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="insp-inspector">Inspector ID / Name</label>
            <input
              id="insp-inspector"
              className="input"
              required
              value={inspInspectorId}
              onChange={(e) => setInspInspectorId(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="insp-date">Inspection Date</label>
            <input
              id="insp-date"
              type="date"
              className="input mono"
              value={inspDate}
              onChange={(e) => setInspDate(e.target.value)}
            />
          </div>

          <div style={{ gridColumn: "1 / -1", display: "flex", flexDirection: "column", gap: 8 }}>
            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
              <strong style={{ fontSize: "var(--text-sm)" }}>Physical Measurements</strong>
              <button
                type="button"
                className="btn"
                onClick={() => {
                  const calGauge = gaugeRows.find((g) => g.status !== "Overdue") ?? gaugeRows[0];
                  setInspMeasurements((prev) => [
                    ...prev,
                    {
                      characteristic_id: `B${prev.length + 1}`,
                      label: `Feature ${prev.length + 1}`,
                      nominal: "25.000",
                      tolPlus: "0.025",
                      tolMinus: "0.025",
                      gauge_id: calGauge?.id ?? "",
                      measured_value: "25.000",
                      unit: "mm",
                    },
                  ]);
                }}
              >
                <Plus size={12} />
                <span>Add Row</span>
              </button>
            </div>
            {inspMeasurements.map((m, idx) => {
              const nom = parseDecimal(m.nominal);
              const tp = Math.abs(parseDecimal(m.tolPlus));
              const tm = Math.abs(parseDecimal(m.tolMinus));
              const val = parseDecimal(m.measured_value);
              const inTol = val >= nom - tm && val <= nom + tp;
              const selectedGauge = gaugeRows.find((g) => g.id === m.gauge_id);
              const gaugeOverdue = selectedGauge?.status === "Overdue";
              return (
                <div
                  key={`meas-${idx}`}
                  style={{
                    display: "grid",
                    gridTemplateColumns: "repeat(auto-fit, minmax(110px, 1fr))",
                    gap: 6,
                    alignItems: "center",
                  }}
                >
                  <input
                    className="input mono"
                    value={m.characteristic_id}
                    onChange={(e) =>
                      setInspMeasurements((prev) =>
                        prev.map((r, i) => (i === idx ? { ...r, characteristic_id: e.target.value } : r)),
                      )
                    }
                    aria-label="Characteristic ID"
                  />
                  <span style={{ fontSize: "var(--text-xs)" }}>
                    {m.label} ({m.nominal} +{m.tolPlus}/-{m.tolMinus})
                  </span>
                  <select
                    className="input mono"
                    value={m.gauge_id}
                    onChange={(e) =>
                      setInspMeasurements((prev) =>
                        prev.map((r, i) => (i === idx ? { ...r, gauge_id: e.target.value } : r)),
                      )
                    }
                    aria-label={`Gauge for ${m.characteristic_id}`}
                  >
                    <option value="">Select Gauge…</option>
                    {gaugeRows.map((g) => (
                      <option key={g.id} value={g.id}>
                        {g.id} ({g.status})
                      </option>
                    ))}
                  </select>
                  <input
                    className="input mono num"
                    required
                    value={m.measured_value}
                    onChange={(e) =>
                      setInspMeasurements((prev) =>
                        prev.map((r, i) => (i === idx ? { ...r, measured_value: e.target.value } : r)),
                      )
                    }
                    aria-label={`Measured value for ${m.characteristic_id}`}
                  />
                  <input
                    className="input mono"
                    value={m.unit}
                    onChange={(e) =>
                      setInspMeasurements((prev) =>
                        prev.map((r, i) => (i === idx ? { ...r, unit: e.target.value } : r)),
                      )
                    }
                    aria-label="Measurement unit"
                  />
                  <span
                    className={`badge ${gaugeOverdue || !inTol ? "badge-red" : "badge-green"}`}
                  >
                    {gaugeOverdue ? "CAL DUE" : inTol ? "PASS" : "OOT"}
                  </span>
                </div>
              );
            })}
          </div>
        </form>
      </DrawerModal>

      {/* Drawer 4: Log NCR */}
      <DrawerModal
        open={ncrDrawerOpen}
        onClose={() => setNcrDrawerOpen(false)}
        title="Log Non-Conformance Report (NCR)"
        subtitle="Documents dimensional, material, or finish non-conformances for MRB disposition."
        width="sm"
        testId="quality-ncr-drawer"
        footer={
          <div style={{ display: "flex", gap: 8, justifyContent: "flex-end" }}>
            <button type="button" className="btn" onClick={() => setNcrDrawerOpen(false)}>
              Cancel
            </button>
            <button
              type="submit"
              form="quality-ncr-form"
              className="btn btn-primary"
              disabled={submittingNcr}
            >
              <AlertOctagon size={13} />
              <span>{submittingNcr ? "Saving…" : "Log NCR"}</span>
            </button>
          </div>
        }
      >
        <form id="quality-ncr-form" onSubmit={(e) => void handleCreateNcr(e)} className="form-grid">
          <div className="field" style={{ gridColumn: "1 / -1" }}>
            <label htmlFor="ncr-wo">Work Order ID (optional)</label>
            <input
              id="ncr-wo"
              list="quality-wo-list"
              className="input mono"
              value={ncrWoId}
              onChange={(e) => {
                const val = e.target.value;
                setNcrWoId(val);
                const found = liveWorkOrders.find((w) => w.id === val);
                if (found) setNcrPartId(found.item_id);
              }}
            />
          </div>
          <div className="field">
            <label htmlFor="ncr-part">Part ID</label>
            <input
              id="ncr-part"
              className="input mono"
              required
              value={ncrPartId}
              onChange={(e) => setNcrPartId(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="ncr-severity">Severity</label>
            <select
              id="ncr-severity"
              className="input"
              value={ncrSeverity}
              onChange={(e) => setNcrSeverity(e.target.value as typeof ncrSeverity)}
            >
              <option value="minor">Minor</option>
              <option value="major">Major</option>
              <option value="critical">Critical</option>
            </select>
          </div>
          <div className="field" style={{ gridColumn: "1 / -1" }}>
            <label htmlFor="ncr-desc">Non-Conformance Description</label>
            <textarea
              id="ncr-desc"
              className="input"
              rows={3}
              required
              value={ncrDescription}
              onChange={(e) => setNcrDescription(e.target.value)}
              placeholder="Describe out-of-tolerance feature, surface defect, or material discrepancy…"
            />
          </div>
        </form>
      </DrawerModal>
    </>
  );
}
