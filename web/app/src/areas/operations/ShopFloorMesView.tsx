import { useState } from "react";
import { Play, RotateCcw, Square, Wrench } from "lucide-react";
import { bomcadApi } from "../../api/client";
import { formatMoney } from "../../lib/format";
import { useAppState } from "../../state/AppStateContext";

interface MesJob {
  workOrderId: string;
  partId: string;
  opSeq: string;
  station: string;
  operator: string;
  status: "Running" | "Idle" | "QA Hold";
  phase: "setup" | "run";
  goodQty: number;
  scrapQty: number;
  targetQty: number;
  actualLabor: string;
  actualMaterial: string;
  actualOverhead: string;
}

const INITIAL_JOBS: MesJob[] = [
  {
    workOrderId: "WO-8821",
    partId: "PRT-MNT-401",
    opSeq: "OP10 · Rough & Finish Mill",
    station: "WC-HAAS-VF4",
    operator: "O. Miller",
    status: "Running",
    phase: "run",
    goodQty: 9,
    scrapQty: 0,
    targetQty: 12,
    actualLabor: "420.00",
    actualMaterial: "684.00",
    actualOverhead: "315.00",
  },
  {
    workOrderId: "WO-8824",
    partId: "PRT-SHF-405",
    opSeq: "OP20 · OD Grind & Inspect",
    station: "WC-DMG-NLX",
    operator: "M. Alvarez",
    status: "QA Hold",
    phase: "setup",
    goodQty: 14,
    scrapQty: 1,
    targetQty: 15,
    actualLabor: "510.00",
    actualMaterial: "1120.00",
    actualOverhead: "390.00",
  },
];

export function ShopFloorMesView() {
  const { activeTenant, isLiveServerConnected, inspect, pushToast, reportApiError } = useAppState();
  const [jobs, setJobs] = useState<MesJob[]>(INITIAL_JOBS);
  const [selectedWo, setSelectedWo] = useState<string>(INITIAL_JOBS[0].workOrderId);

  const handleClock = async (
    job: MesJob,
    action: "clock_in" | "clock_out",
    nextPhase?: "setup" | "run",
  ) => {
    const phase = nextPhase ?? job.phase;
    if (isLiveServerConnected) {
      try {
        await bomcadApi.postMesClock(activeTenant, {
          work_order_id: job.workOrderId,
          work_center: job.station,
          action,
          phase,
        });
      } catch (err) {
        reportApiError(`MES ${action} on ${job.workOrderId}`, err);
        return;
      }
    }
    setJobs((prev) =>
      prev.map((j) =>
        j.workOrderId === job.workOrderId
          ? { ...j, status: action === "clock_in" ? "Running" : "Idle", phase }
          : j,
      ),
    );
    pushToast({
      tone: "ok",
      title: `${action === "clock_in" ? `Clocked In (${phase.toUpperCase()})` : "Clocked Out"} · ${job.workOrderId}`,
      detail: `${job.station} (${job.operator})`,
    });
  };

  const handleScrapRemake = async (job: MesJob) => {
    if (isLiveServerConnected) {
      try {
        await bomcadApi.postScrapRemake(activeTenant, {
          work_order_id: job.workOrderId,
          scrap_qty: "1",
          reason: "Tool chatter — auto-issue remake bar stock",
        });
      } catch (err) {
        reportApiError(`Scrap & remake on ${job.workOrderId}`, err);
        return;
      }
    }
    setJobs((prev) =>
      prev.map((j) =>
        j.workOrderId === job.workOrderId ? { ...j, scrapQty: j.scrapQty + 1 } : j,
      ),
    );
    pushToast({
      tone: "warn",
      title: `Recorded 1 scrap & queued remake on ${job.workOrderId}`,
      detail: "Variance posted to GL 5620 Scrap Cycle Variance.",
    });
  };

  return (
    <>
      <div className="view-header">
        <div>
          <h1 className="view-title">Shop Floor Execution (MES)</h1>
          <p className="view-subtitle">
            Station timers, real-time work-order costing (material + labor + overhead), and scrap/remake disposition.
          </p>
        </div>
      </div>

      <div style={{ display: "grid", gap: "var(--gap-md)" }}>
        {jobs.map((job) => {
          const totalCost =
            Number(job.actualLabor) + Number(job.actualMaterial) + Number(job.actualOverhead);
          return (
            <div
              key={job.workOrderId}
              className="card"
              onClick={() => {
                setSelectedWo(job.workOrderId);
                inspect({
                  id: job.workOrderId,
                  kind: "MES Work Order",
                  area: "operations",
                  title: `${job.partId} · ${job.opSeq}`,
                  status: {
                    label: job.status,
                    tone: job.status === "Running" ? "green" : job.status === "QA Hold" ? "red" : "neutral",
                  },
                  deepLink: `bomcad://${activeTenant}/operations/mes/${job.workOrderId}`,
                  sections: [
                    {
                      title: "Live Job Costing",
                      items: [
                        { label: "Station", value: job.station, mono: true },
                        { label: "Clock Phase", value: job.phase === "setup" ? "Setup" : "Run", mono: true },
                        { label: "Operator", value: job.operator },
                        { label: "Good / Scrap / Target", value: `${job.goodQty} / ${job.scrapQty} / ${job.targetQty}`, mono: true },
                        { label: "Direct Material", value: formatMoney(job.actualMaterial), mono: true },
                        { label: "Direct Labor", value: formatMoney(job.actualLabor), mono: true },
                        { label: "Machine Overhead", value: formatMoney(job.actualOverhead), mono: true },
                        { label: "Total Actual WIP", value: formatMoney(totalCost), mono: true },
                      ],
                    },
                  ],
                });
              }}
              style={{
                cursor: "pointer",
                borderColor: selectedWo === job.workOrderId ? "var(--selection-amber)" : undefined,
              }}
            >
              <div className="card-header">
                <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                  <Wrench size={14} style={{ color: "var(--accent)" }} />
                  <span className="mono" style={{ fontWeight: 700 }}>{job.workOrderId}</span>
                  <span>· {job.partId}</span>
                  <span
                    className={`badge ${
                      job.status === "Running" ? "badge-green" : job.status === "QA Hold" ? "badge-red" : "badge-neutral"
                    }`}
                  >
                    {job.status}
                  </span>
                  <span className="badge badge-teal mono">
                    {job.phase === "setup" ? "Setup" : "Run"}
                  </span>
                </div>
                <div style={{ display: "flex", gap: 6, alignItems: "center" }} onClick={(e) => e.stopPropagation()}>
                  <div className="segmented" role="group" aria-label={`Clock phase for ${job.workOrderId}`}>
                    <button
                      type="button"
                      className={job.phase === "setup" ? "active" : ""}
                      onClick={() => handleClock(job, "clock_in", "setup")}
                    >
                      Setup
                    </button>
                    <button
                      type="button"
                      className={job.phase === "run" ? "active" : ""}
                      onClick={() => handleClock(job, "clock_in", "run")}
                    >
                      Run
                    </button>
                  </div>
                  {job.status === "Running" ? (
                    <button type="button" className="btn" onClick={() => handleClock(job, "clock_out")}>
                      <Square size={12} />
                      <span>Clock Out</span>
                    </button>
                  ) : (
                    <button type="button" className="btn btn-primary" onClick={() => handleClock(job, "clock_in")}>
                      <Play size={12} />
                      <span>Clock In</span>
                    </button>
                  )}
                  <button type="button" className="btn" onClick={() => handleScrapRemake(job)}>
                    <RotateCcw size={12} />
                    <span>Scrap + Remake</span>
                  </button>
                </div>
              </div>
              <div className="card-body">
                <div className="kpi-grid">
                  <div>
                    <div className="kpi-label">Station / Op</div>
                    <div className="mono" style={{ fontWeight: 600 }}>{job.station}</div>
                    <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>{job.opSeq}</div>
                  </div>
                  <div>
                    <div className="kpi-label">Yield (Good / Scrap / Target)</div>
                    <div className="mono num" style={{ fontWeight: 700 }}>
                      {job.goodQty} / <span className="money-neg">{job.scrapQty}</span> / {job.targetQty} EA
                    </div>
                  </div>
                  <div>
                    <div className="kpi-label">Live Actual WIP Cost</div>
                    <div className="money" style={{ fontWeight: 700 }}>{formatMoney(totalCost)}</div>
                    <div className="mono" style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                      Mat {formatMoney(job.actualMaterial)} · Lab {formatMoney(job.actualLabor)}
                    </div>
                  </div>
                </div>
              </div>
            </div>
          );
        })}
      </div>
    </>
  );
}
