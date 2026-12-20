import { useState } from "react";
import { LogIn, LogOut, Plus, Send } from "lucide-react";
import type {
  MesFrozenAsBuiltDto,
  MesGateDto,
  MesGenealogyLinkDto,
  MesQuarantineIntentDto,
  MesStationDto,
} from "../../../api/mesClient";
import { GenealogyQaPanel } from "./GenealogyQaPanel";
import type { ShopWorkOrder } from "./shopTypes";

export interface StationDispatchViewProps {
  stations: MesStationDto[];
  workOrders: ShopWorkOrder[];
  gates: MesGateDto[];
  quarantineIntents: MesQuarantineIntentDto[];
  genealogyLinks: MesGenealogyLinkDto[];
  frozenAsBuilt: MesFrozenAsBuiltDto[];
  canDispatch: boolean;
  canMeasureQa: boolean;
  canUnlockQa: boolean;
  busy: boolean;
  onCreateStation: (payload: { station_id: string; work_center_id: string; display_name: string }) => Promise<void> | void;
  onSession: (stationId: string, action: "login" | "logout") => Promise<void> | void;
  onDispatch: (stationId: string, workOrderId: string, seq: number, priority: string) => Promise<void> | void;
  onRecordQa: Parameters<typeof GenealogyQaPanel>[0]["onRecordQa"];
  onUnlockGate: Parameters<typeof GenealogyQaPanel>[0]["onUnlockGate"];
  onBindGenealogy: Parameters<typeof GenealogyQaPanel>[0]["onBindGenealogy"];
  onFreezeGenealogy: Parameters<typeof GenealogyQaPanel>[0]["onFreezeGenealogy"];
}

export function StationDispatchView({
  stations,
  workOrders,
  gates,
  quarantineIntents,
  genealogyLinks,
  frozenAsBuilt,
  canDispatch,
  canMeasureQa,
  canUnlockQa,
  busy,
  onCreateStation,
  onSession,
  onDispatch,
  onRecordQa,
  onUnlockGate,
  onBindGenealogy,
  onFreezeGenealogy,
}: StationDispatchViewProps) {
  const [addingStation, setAddingStation] = useState(false);
  const [newStationId, setNewStationId] = useState("");
  const [newWcId, setNewWcId] = useState("WC-LASER");
  const [newDisplayName, setNewDisplayName] = useState("");
  const [dispatchWo, setDispatchWo] = useState<Record<string, string>>({});
  const [dispatchSeq, setDispatchSeq] = useState<Record<string, string>>({});

  return (
    <div style={{ display: "grid", gap: 20 }} data-testid="shop-stations-view">
      <section style={{ display: "grid", gap: 12 }}>
        <div style={{ display: "flex", flexWrap: "wrap", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
          <div>
            <h2 style={{ margin: 0, fontSize: 16 }}>Stations &amp; Dispatch Queues</h2>
            <p style={{ margin: "2px 0 0", fontSize: 13, color: "var(--ink-secondary)" }}>
              {stations.length} registered {stations.length === 1 ? "station" : "stations"}
            </p>
          </div>
          {canDispatch && (
            <button type="button" className="btn" onClick={() => setAddingStation(open => !open)}>
              <Plus size={14} /> {addingStation ? "Close" : "Register station"}
            </button>
          )}
        </div>

        {addingStation && canDispatch && (
          <form
            className="shop-section-box"
            onSubmit={e => {
              e.preventDefault();
              if (!newStationId.trim() || !newWcId.trim()) return;
              void onCreateStation({
                station_id: newStationId.trim(),
                work_center_id: newWcId.trim(),
                display_name: newDisplayName.trim() || newStationId.trim(),
              });
              setNewStationId("");
              setNewDisplayName("");
              setAddingStation(false);
            }}
          >
            <div className="shop-form-grid">
              <label>
                Station ID
                <input type="text" className="input" placeholder="ST-MILL-2" value={newStationId} onChange={e => setNewStationId(e.target.value)} required />
              </label>
              <label>
                Work center ID
                <input type="text" className="input" placeholder="WC-MILL" value={newWcId} onChange={e => setNewWcId(e.target.value)} required />
              </label>
              <label className="shop-form-span">
                Display name
                <input type="text" className="input" placeholder="Haas VF-4 Kiosk" value={newDisplayName} onChange={e => setNewDisplayName(e.target.value)} />
              </label>
            </div>
            <div>
              <button type="submit" className="btn btn-primary" disabled={busy}>Save station</button>
            </div>
          </form>
        )}

        {stations.length === 0 ? (
          <div className="shop-section-box">
            <p style={{ margin: 0, fontSize: 13, color: "var(--ink-muted)" }}>
              No stations registered yet. Register a station to dispatch prioritized routing steps.
            </p>
          </div>
        ) : (
          <div className="shop-station-grid">
            {stations.map(st => {
              const selectedWoId = dispatchWo[st.station_id] ?? workOrders[0]?.workOrderId ?? "";
              const selectedWoObj = workOrders.find(w => w.workOrderId === selectedWoId);
              const selectedSeq = dispatchSeq[st.station_id] ?? String(selectedWoObj?.operations[0]?.seq ?? 10);

              return (
                <article key={st.station_id} className="shop-station-card">
                  <div style={{ display: "flex", justifyContent: "space-between", alignItems: "flex-start", gap: 8 }}>
                    <div>
                      <strong style={{ fontSize: 14, color: "var(--ink-primary)" }}>{st.display_name}</strong>
                      <div style={{ fontSize: 12, color: "var(--ink-muted)" }}>
                        {st.station_id} · {st.work_center_id}
                      </div>
                    </div>
                    <span className="shop-status-pill" data-tone={st.active_operator ? "ok" : undefined}>
                      {st.active_operator ? st.active_operator : "Idle"}
                    </span>
                  </div>

                  {st.active_work_order && (
                    <div style={{ fontSize: 13, color: "var(--ink-secondary)" }}>
                      Active: <strong>{st.active_work_order}</strong>
                      {st.active_operation_seq ? ` · OP${st.active_operation_seq}` : ""}
                    </div>
                  )}

                  {st.queue.length > 0 ? (
                    <ul style={{ margin: 0, paddingLeft: 16, fontSize: 13, display: "grid", gap: 4 }}>
                      {st.queue.map(item => (
                        <li key={`${item.work_order_id}-${item.routing_step_seq}`}>
                          <strong>{item.work_order_id}</strong> · OP{item.routing_step_seq}
                          {st.next_ready?.work_order_id === item.work_order_id
                            && st.next_ready?.routing_step_seq === item.routing_step_seq && (
                              <span className="shop-status-pill" data-tone="info" style={{ marginLeft: 6 }}>Next ready</span>
                            )}
                        </li>
                      ))}
                    </ul>
                  ) : (
                    <p style={{ margin: 0, fontSize: 12, color: "var(--ink-muted)" }}>Queue empty.</p>
                  )}

                  {canDispatch && (
                    <div style={{ display: "grid", gap: 8, paddingTop: 8, borderTop: "1px solid var(--line-subtle)" }}>
                      <div style={{ display: "flex", gap: 6 }}>
                        {st.active_operator ? (
                          <button type="button" className="btn" disabled={busy} onClick={() => void onSession(st.station_id, "logout")}>
                            <LogOut size={13} /> Sign out
                          </button>
                        ) : (
                          <button type="button" className="btn" disabled={busy} onClick={() => void onSession(st.station_id, "login")}>
                            <LogIn size={13} /> Sign in
                          </button>
                        )}
                      </div>

                      {workOrders.length > 0 && (
                        <div style={{ display: "flex", gap: 6, flexWrap: "wrap", alignItems: "center" }}>
                          <select
                            className="select"
                            aria-label={`Work order for ${st.station_id}`}
                            value={selectedWoId}
                            onChange={e => setDispatchWo(prev => ({ ...prev, [st.station_id]: e.target.value }))}
                          >
                            {workOrders.map(wo => (
                              <option key={wo.workOrderId} value={wo.workOrderId}>{wo.workOrderId}</option>
                            ))}
                          </select>
                          <input
                            type="number"
                            className="input"
                            style={{ width: 64 }}
                            aria-label={`Op seq for ${st.station_id}`}
                            value={selectedSeq}
                            onChange={e => setDispatchSeq(prev => ({ ...prev, [st.station_id]: e.target.value }))}
                          />
                          <button
                            type="button"
                            className="btn"
                            disabled={busy || !selectedWoId}
                            onClick={() => void onDispatch(st.station_id, selectedWoId, Number(selectedSeq) || 10, "normal")}
                          >
                            <Send size={13} /> Dispatch
                          </button>
                        </div>
                      )}
                    </div>
                  )}
                </article>
              );
            })}
          </div>
        )}
      </section>

      <GenealogyQaPanel
        workOrders={workOrders}
        gates={gates}
        quarantineIntents={quarantineIntents}
        genealogyLinks={genealogyLinks}
        frozenAsBuilt={frozenAsBuilt}
        canMeasureQa={canMeasureQa}
        canUnlockQa={canUnlockQa}
        canBindGenealogy={canDispatch}
        busy={busy}
        onRecordQa={onRecordQa}
        onUnlockGate={onUnlockGate}
        onBindGenealogy={onBindGenealogy}
        onFreezeGenealogy={onFreezeGenealogy}
      />
    </div>
  );
}
