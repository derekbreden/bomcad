import { useEffect, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { Activity, ClipboardList, Cpu, Plus, Wrench } from "lucide-react";
import { bomcadApi, formatApiError } from "../../../api/client";
import { invalidateProduction } from "../../../api/invalidateWorkOrders";
import { mesApi } from "../../../api/mesClient";
import { inBrowserSample } from "../../../lib/browserSample";
import { parseDecimal, todayIsoDate } from "../../../lib/format";
import { consumeNavHint, useNavHintListener } from "../../../lib/navHints";
import { useAppState, useCapabilities } from "../../../state/AppStateContext";
import { WoReleaseModal, type WoReleaseModalJob } from "../WoReleaseModal";
import { BenchQueueView } from "./BenchQueueView";
import { LogYieldModal, PauseModal, ScrapRemakeModal } from "./ClockModals";
import { OeeDowntimeView } from "./OeeDowntimeView";
import { OperationRowDrawer } from "./OperationRowDrawer";
import { StationDispatchView } from "./StationDispatchView";
import { WorkOrderModals } from "./WorkOrderModals";
import { WorkOrderTable } from "./WorkOrderTable";
import { type ShopOperationRow, type ShopTab, type ShopWorkOrder } from "./shopTypes";
import { useShopData } from "./useShopData";
import "./shop.css";

function validTab(raw?: string | null): ShopTab | null {
  if (raw === "bench" || raw === "orders" || raw === "stations" || raw === "oee") return raw;
  if (raw === "table") return "orders";
  if (raw === "cards") return "bench";
  return null;
}

export function ShopView() {
  const queryClient = useQueryClient();
  const { activeTenant, activeCompany, isLiveServerConnected, navigate, pushToast } = useAppState();
  const caps = useCapabilities();
  const liveAuth = isLiveServerConnected && !inBrowserSample;

  const canRelease = !isLiveServerConnected || caps.can_release_production;
  const canClock = !isLiveServerConnected || caps.can_post_stock;
  const canEditPlanning = !isLiveServerConnected || caps.can_edit_planning_params;
  const canMeasureQa = !isLiveServerConnected || caps.can_manage_quality || caps.can_post_stock || caps.can_release_production;
  const canUnlockQa = !isLiveServerConnected || caps.can_manage_quality;

  const [tab, setTab] = useState<ShopTab>("bench");
  const [focusedWoId, setFocusedWoId] = useState<string | null>(null);
  const [wcFilter, setWcFilter] = useState("");
  const [busyKey, setBusyKey] = useState<string | null>(null);

  const [pauseTarget, setPauseTarget] = useState<{ wo: ShopWorkOrder; op: ShopOperationRow } | null>(null);
  const [yieldTarget, setYieldTarget] = useState<{ wo: ShopWorkOrder; op: ShopOperationRow } | null>(null);
  const [scrapTarget, setScrapTarget] = useState<{ wo: ShopWorkOrder; op: ShopOperationRow } | null>(null);
  const [drawerWoId, setDrawerWoId] = useState<string | null>(null);
  const [releaseJob, setReleaseJob] = useState<WoReleaseModalJob | null>(null);
  const [completeWo, setCompleteWo] = useState<ShopWorkOrder | null>(null);
  const [newWoOpen, setNewWoOpen] = useState(false);
  const [splitWo, setSplitWo] = useState<ShopWorkOrder | null>(null);
  const [rescheduleWos, setRescheduleWos] = useState<ShopWorkOrder[]>([]);

  useNavHintListener(() => {
    const nextTab = validTab(consumeNavHint("bomcad.mes.tab")) ?? validTab(consumeNavHint("bomcad.mes.viewMode"));
    if (nextTab) setTab(nextTab);
    const focus = consumeNavHint("bomcad.mes.focusWorkOrderId");
    if (focus) setFocusedWoId(focus);
  });

  const data = useShopData(activeTenant, activeCompany, liveAuth, tab, focusedWoId, wcFilter);
  const { workOrders, activeWoId, costingByWo, catalog } = data;
  const drawerWo = drawerWoId ? workOrders.find(w => w.workOrderId === drawerWoId) ?? null : null;

  async function refreshAll(woId?: string) {
    await invalidateProduction(queryClient, activeTenant);
    if (woId) await queryClient.invalidateQueries({ queryKey: ["wo-costing", activeTenant, woId] });
  }

  function reportErr(label: string, err: unknown) {
    pushToast({ tone: "error", title: label, detail: formatApiError(err).message });
  }

  async function runAction(key: string, label: string, fn: () => Promise<void>, woId?: string) {
    if (!liveAuth) {
      pushToast({ tone: "info", title: label, detail: "Sample preview is read-only. Open your company workspace to record live shop actions." });
      return;
    }
    setBusyKey(key);
    try {
      await fn();
      await refreshAll(woId);
    } catch (err) {
      reportErr(label, err);
    } finally {
      setBusyKey(null);
    }
  }

  useEffect(() => {
    if (!focusedWoId && workOrders.length > 0) setFocusedWoId(workOrders[0].workOrderId);
  }, [focusedWoId, workOrders]);

  const runningOps = workOrders.reduce((n, wo) => n + wo.operations.filter(op => op.status === "Running").length, 0);
  const hasExternalOrders = workOrders.some(wo => Boolean(wo.external));
  const toReleaseJob = (wo: ShopWorkOrder): WoReleaseModalJob => ({
    workOrderId: wo.workOrderId,
    partId: wo.partId,
    targetQty: wo.targetQty,
    dueDate: wo.dueDate,
    plantId: wo.plantId,
    components: wo.components,
  });

  return (
    <div className="shop-view" data-testid="shop-view">
      <header className="shop-head">
        <div className="shop-head-title">
          <h1>Shop Floor</h1>
          <p>{workOrders.length} active work orders · {runningOps} operations running</p>
        </div>
        <div className="shop-head-actions">
          {canRelease && (
            <button type="button" className="btn btn-primary" data-testid="new-work-order-btn" onClick={() => setNewWoOpen(true)}>
              <Plus size={14} /> New Work Order
            </button>
          )}
        </div>
      </header>

      <nav className="shop-tabs" role="tablist" aria-label="Shop floor sections">
        <button type="button" role="tab" className="shop-tab" data-testid="shop-tab-bench" aria-selected={tab === "bench"} onClick={() => setTab("bench")}>
          <Wrench size={14} /> Today’s Bench <span className="shop-tab-count">{workOrders.length}</span>
        </button>
        <button type="button" role="tab" className="shop-tab" data-testid="shop-tab-orders" aria-selected={tab === "orders"} onClick={() => setTab("orders")}>
          <ClipboardList size={14} /> Work Orders
        </button>
        <button type="button" role="tab" className="shop-tab" data-testid="shop-tab-stations" aria-selected={tab === "stations"} onClick={() => setTab("stations")}>
          <Cpu size={14} /> Stations &amp; Dispatch
        </button>
        <button type="button" role="tab" className="shop-tab" data-testid="shop-tab-oee" aria-selected={tab === "oee"} onClick={() => setTab("oee")}>
          <Activity size={14} /> OEE &amp; Downtime
        </button>
      </nav>

      {tab === "bench" && (
        <BenchQueueView
          workOrders={workOrders}
          focusedWoId={activeWoId}
          costingByWo={costingByWo}
          canClock={canClock}
          canRelease={canRelease}
          busyKey={busyKey}
          onFocusWo={setFocusedWoId}
          onClockPhase={(wo, op, phase) => {
            const now = new Date().toISOString();
            void runAction(op.key, `Clock ${phase}`, async () => {
              if (phase === "start_unattended_spindle") {
                await mesApi.recordClock(activeTenant, {
                  action: "start_unattended_spindle",
                  work_order_id: wo.workOrderId,
                  routing_step_seq: op.seq,
                  started_at: now,
                  company: activeCompany,
                });
              } else {
                await mesApi.recordClock(activeTenant, {
                  action: phase,
                  station_id: op.stationId || op.workCenterId,
                  work_order_id: wo.workOrderId,
                  routing_step_seq: op.seq,
                  started_at: now,
                  company: activeCompany,
                });
              }
            }, wo.workOrderId);
          }}
          onResume={(wo, op) => {
            void runAction(op.key, "Resume operation", async () => {
              await mesApi.recordClock(activeTenant, {
                action: "resume",
                work_order_id: wo.workOrderId,
                routing_step_seq: op.seq,
                resumed_at: new Date().toISOString(),
                company: activeCompany,
              });
            }, wo.workOrderId);
          }}
          onOpenPause={(wo, op) => setPauseTarget({ wo, op })}
          onOpenYield={(wo, op) => setYieldTarget({ wo, op })}
          onTransfer={(wo, op, qty) => {
            if (!op.nextSeq) return;
            void runAction(op.key, "Release to next op", async () => {
              await mesApi.recordTransfer(activeTenant, {
                company: activeCompany,
                work_order_id: wo.workOrderId,
                from_seq: op.seq,
                to_seq: op.nextSeq!,
                qty: String(qty),
              });
              pushToast({ tone: "ok", title: `Released ${qty} pcs to OP${op.nextSeq}` });
            }, wo.workOrderId);
          }}
          onOpenScrap={(wo, op) => setScrapTarget({ wo, op })}
          onOpenDrawer={wo => setDrawerWoId(wo.workOrderId)}
          onOpenRelease={wo => setReleaseJob(toReleaseJob(wo))}
        />
      )}

      {tab === "orders" && (
        <WorkOrderTable
          workOrders={workOrders}
          focusedWoId={activeWoId}
          costingByWo={costingByWo}
          canRelease={canRelease}
          canClock={canClock}
          canEditPlanning={canEditPlanning}
          onFocusWo={setFocusedWoId}
          onOpenRelease={wo => setReleaseJob(toReleaseJob(wo))}
          onOpenBenchFor={wo => { setFocusedWoId(wo.workOrderId); setTab("bench"); }}
          onOpenDrawer={wo => setDrawerWoId(wo.workOrderId)}
          onOpenCompleteFg={wo => setCompleteWo(wo)}
          onOpenSplit={wo => setSplitWo(wo)}
          onOpenReschedule={wos => setRescheduleWos(wos)}
          onToggleRush={(wos, nextRush) => {
            void runAction("bulk-rush", "Update rush priority", async () => {
              await Promise.all(wos.map(wo => bomcadApi.updateWorkOrderComponents(activeTenant, wo.workOrderId, {
                company: activeCompany,
                is_rush: nextRush,
                priority: nextRush ? "rush" : "normal",
                components: wo.components,
              })));
            });
          }}
          onBulkRelease={wos => {
            const planned = wos.filter(wo => wo.statusLabel === "Planned");
            void runAction("bulk-release", "Bulk release", async () => {
              await Promise.all(planned.map(wo => bomcadApi.releaseWorkOrder(activeTenant, wo.workOrderId, { company: activeCompany })));
            });
          }}
        />
      )}

      {tab === "stations" && (
        <StationDispatchView
          stations={data.stations}
          workOrders={workOrders}
          gates={data.gates}
          quarantineIntents={data.quarantineIntents}
          genealogyLinks={data.genealogyLinks}
          frozenAsBuilt={data.frozenAsBuilt}
          canDispatch={canClock}
          canMeasureQa={canMeasureQa}
          canUnlockQa={canUnlockQa}
          busy={Boolean(busyKey)}
          onCreateStation={payload => runAction("station-create", "Register station", async () => {
            await mesApi.createStation(activeTenant, { ...payload, company: activeCompany, touch_kiosk_mode: true });
          })}
          onSession={(stationId, action) => runAction(`st-${stationId}`, "Station session", async () => {
            await mesApi.stationSession(activeTenant, stationId, { company: activeCompany, action });
          })}
          onDispatch={(stationId, workOrderId, seq, priority) => runAction(`disp-${stationId}`, "Dispatch to station", async () => {
            await mesApi.dispatchStation(activeTenant, stationId, {
              company: activeCompany,
              work_order_id: workOrderId,
              routing_step_seq: seq,
              priority,
            });
          }, workOrderId)}
          onRecordQa={payload => runAction("qa-measure", "Record QA measurement", async () => {
            await mesApi.recordQaMeasure(activeTenant, {
              company: activeCompany,
              station_id: payload.station_id,
              work_order_id: payload.work_order_id,
              routing_step_seq: payload.routing_step_seq,
              plan_id: payload.plan_id,
              measurements: [{
                characteristic_name: payload.characteristic,
                measured_value: payload.measured_value,
                nominal: payload.nominal,
                upper_tol: payload.tol_plus,
                lower_tol: payload.tol_minus,
                unit: "mm",
              }],
            });
          }, payload.work_order_id)}
          onUnlockGate={gate => runAction("qa-unlock", "Unlock QA gate", async () => {
            await mesApi.unlockQaGate(activeTenant, {
              company: activeCompany,
              work_order_id: gate.work_order_id,
              routing_step_seq: gate.routing_step_seq,
              parent_serial: gate.parent_serial ?? undefined,
              ncr_id: gate.blocking_ncr_id ?? "NCR-MRB",
            });
          }, gate.work_order_id)}
          onBindGenealogy={payload => runAction("gen-bind", "Bind genealogy", async () => {
            await mesApi.bindGenealogy(activeTenant, {
              company: activeCompany,
              work_order_id: payload.work_order_id,
              parent_serial: payload.parent_serial,
              component_part: payload.component_part,
              child_lot_or_serial: { lot: payload.lot_or_serial },
              qty: payload.qty,
              solid_name: payload.solid_name,
            });
          }, payload.work_order_id)}
          onFreezeGenealogy={(workOrderId, parentSerial) => runAction("gen-freeze", "Freeze As-Built", async () => {
            await mesApi.freezeGenealogy(activeTenant, {
              company: activeCompany,
              work_order_id: workOrderId,
              parent_serial: parentSerial,
            });
          }, workOrderId)}
        />
      )}

      {tab === "oee" && (
        <OeeDowntimeView
          report={data.oeeReport}
          workCenterFilter={wcFilter}
          onWorkCenterFilterChange={setWcFilter}
          outboxEvents={data.outboxEvents}
          hasExternalOrders={hasExternalOrders}
          canWrite={canClock}
          busy={Boolean(busyKey)}
          onRefresh={() => {
            void queryClient.invalidateQueries({ queryKey: ["mes-oee", activeTenant] });
            void queryClient.invalidateQueries({ queryKey: ["mes-external-outbox", activeTenant] });
          }}
          onLogMachineEvent={payload => runAction("machine-event", "Record machine event", async () => {
            await mesApi.recordMachineEvent(activeTenant, {
              company: activeCompany,
              event_key: `ui-${payload.work_center_id}-${Date.now()}`,
              ...payload,
            });
          })}
          onAckOutbox={(eventId, ack) => runAction(`outbox-${eventId}`, "Outbox delivery", async () => {
            await mesApi.ackExternalOutbox(activeTenant, eventId, { company: activeCompany, ack });
          })}
        />
      )}

      <PauseModal
        target={pauseTarget}
        catalog={catalog}
        busy={Boolean(busyKey)}
        onClose={() => setPauseTarget(null)}
        onSubmit={payload => runAction(payload.op.key, "Pause operation", async () => {
          await mesApi.recordClock(activeTenant, {
            action: "pause",
            work_order_id: payload.wo.workOrderId,
            routing_step_seq: payload.op.seq,
            paused_at: new Date().toISOString(),
            reason: payload.reason,
            category: payload.category,
            reason_code: payload.reasonCode,
            report_breakdown: payload.reportBreakdown,
            company: activeCompany,
          });
          setPauseTarget(null);
        }, payload.wo.workOrderId)}
      />

      <LogYieldModal
        target={yieldTarget}
        catalog={catalog}
        busy={Boolean(busyKey)}
        onClose={() => setYieldTarget(null)}
        onSubmit={payload => runAction(payload.op.key, "Complete operation", async () => {
          await mesApi.recordClock(activeTenant, {
            action: "complete_operation",
            work_order_id: payload.wo.workOrderId,
            routing_step_seq: payload.op.seq,
            completed_at: new Date().toISOString(),
            good_qty: payload.goodQty,
            scrap_qty: payload.scrapQty,
            ...(payload.scrapCategory && {
              scrap_category: payload.scrapCategory,
              scrap_reason_code: payload.scrapReasonCode,
              scrap_reason: payload.scrapReason,
            }),
            company: activeCompany,
          });
          if (payload.releaseToNext && payload.op.nextSeq && parseDecimal(payload.goodQty) > 0) {
            await mesApi.recordTransfer(activeTenant, {
              company: activeCompany,
              work_order_id: payload.wo.workOrderId,
              from_seq: payload.op.seq,
              to_seq: payload.op.nextSeq,
              qty: payload.goodQty,
            });
          }
          setYieldTarget(null);
        }, payload.wo.workOrderId)}
      />

      <ScrapRemakeModal
        target={scrapTarget}
        catalog={catalog}
        busy={Boolean(busyKey)}
        onClose={() => setScrapTarget(null)}
        onSubmit={payload => runAction(payload.op.key, "Log scrap + remake", async () => {
          await bomcadApi.postScrapRemake(activeTenant, {
            work_order_id: payload.wo.workOrderId,
            seq: payload.op.seq,
            scrap_qty: payload.scrapQty,
            scrap_date: todayIsoDate(),
            reason: payload.reason,
            company: activeCompany,
          });
          setScrapTarget(null);
        }, payload.wo.workOrderId)}
      />

      <OperationRowDrawer
        wo={drawerWo}
        costing={drawerWo ? costingByWo[drawerWo.workOrderId] : undefined}
        canClock={canClock}
        canRelease={canRelease}
        busy={Boolean(busyKey)}
        onClose={() => setDrawerWoId(null)}
        onTransfer={(wo, op, qty) => runAction(op.key, "Transfer to next op", async () => {
          if (!op.nextSeq) return;
          await mesApi.recordTransfer(activeTenant, {
            company: activeCompany,
            work_order_id: wo.workOrderId,
            from_seq: op.seq,
            to_seq: op.nextSeq,
            qty: String(qty),
          });
        }, wo.workOrderId)}
        onKit={wo => runAction("kit", "Issue kit", async () => {
          await bomcadApi.kitWorkOrder(activeTenant, wo.workOrderId, { company: activeCompany });
        }, wo.workOrderId)}
        onOutsideSend={(wo, vendorId, qty) => runAction("osp-send", "Send outside process", async () => {
          await bomcadApi.sendOutsideProcess(activeTenant, wo.workOrderId, { company: activeCompany, vendor_id: vendorId, qty });
        }, wo.workOrderId)}
        onOutsideReceive={(wo, qty) => runAction("osp-recv", "Receive outside process", async () => {
          await bomcadApi.receiveOutsideProcess(activeTenant, wo.workOrderId, { company: activeCompany, qty });
        }, wo.workOrderId)}
        onRemnantReturn={(wo, partId, lengthIn) => runAction("remnant", "Return bar remnant", async () => {
          await bomcadApi.returnWorkOrderRemnant(activeTenant, wo.workOrderId, {
            company: activeCompany,
            part_id: partId,
            length_in: lengthIn,
          });
        }, wo.workOrderId)}
      />

      <WoReleaseModal
        job={releaseJob}
        activeTenant={activeTenant}
        activeCompany={activeCompany}
        isLiveServerConnected={liveAuth}
        liveAuthenticated={liveAuth}
        onClose={() => setReleaseJob(null)}
        onReleased={async woId => { setReleaseJob(null); await refreshAll(woId); }}
        navigate={navigate}
        pushToast={pushToast}
        reportApiError={reportErr}
      />

      <WorkOrderModals
        completeWo={completeWo}
        newWoOpen={newWoOpen}
        splitWo={splitWo}
        rescheduleWos={rescheduleWos}
        items={data.itemsList}
        plants={data.plantIds}
        busy={Boolean(busyKey)}
        onCloseComplete={() => setCompleteWo(null)}
        onSubmitComplete={(wo, goodQty, serials) => runAction("complete-fg", "Receive finished goods", async () => {
          await bomcadApi.completeWorkOrder(activeTenant, wo.workOrderId, {
            company: activeCompany,
            good_qty: goodQty,
            ...(serials.length > 0 && { serials }),
          });
          setCompleteWo(null);
        }, wo.workOrderId)}
        onCloseNew={() => setNewWoOpen(false)}
        onSubmitNew={payload => runAction("new-wo", "Create work order", async () => {
          await bomcadApi.createWorkOrder(activeTenant, { ...payload, company: activeCompany });
          setNewWoOpen(false);
        })}
        onCloseSplit={() => setSplitWo(null)}
        onSubmitSplit={(wo, splitQty, dueDate, isRush, reason) => runAction("split", "Split work order", async () => {
          await bomcadApi.splitWorkOrder(activeTenant, wo.workOrderId, {
            company: activeCompany,
            split_qty: splitQty,
            due_date: dueDate,
            is_rush: isRush,
            reason,
          });
          setSplitWo(null);
        }, wo.workOrderId)}
        onCloseReschedule={() => setRescheduleWos([])}
        onSubmitReschedule={(wos, dueDate, reason) => runAction("resched", "Reschedule work orders", async () => {
          await Promise.all(wos.map(wo => bomcadApi.rescheduleWorkOrder(activeTenant, wo.workOrderId, {
            company: activeCompany,
            due_date: dueDate,
            reason,
          })));
          setRescheduleWos([]);
        })}
      />
    </div>
  );
}
