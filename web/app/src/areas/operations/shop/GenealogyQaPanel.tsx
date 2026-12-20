import { useState } from "react";
import { LockOpen, QrCode, ShieldAlert, ShieldCheck, Snowflake } from "lucide-react";
import type {
  MesFrozenAsBuiltDto,
  MesGateDto,
  MesGenealogyLinkDto,
  MesQuarantineIntentDto,
} from "../../../api/mesClient";
import type { ShopWorkOrder } from "./shopTypes";

export interface GenealogyQaPanelProps {
  workOrders: ShopWorkOrder[];
  gates: MesGateDto[];
  quarantineIntents: MesQuarantineIntentDto[];
  genealogyLinks: MesGenealogyLinkDto[];
  frozenAsBuilt: MesFrozenAsBuiltDto[];
  canMeasureQa: boolean;
  canUnlockQa: boolean;
  canBindGenealogy: boolean;
  busy: boolean;
  onRecordQa: (payload: {
    station_id: string;
    work_order_id: string;
    routing_step_seq: number;
    plan_id: string;
    characteristic: string;
    measured_value: string;
    nominal: string;
    tol_plus: string;
    tol_minus: string;
  }) => Promise<void> | void;
  onUnlockGate: (gate: MesGateDto) => Promise<void> | void;
  onBindGenealogy: (payload: {
    work_order_id: string;
    parent_serial: string;
    component_part: string;
    lot_or_serial: string;
    qty: string;
    solid_name: string;
  }) => Promise<void> | void;
  onFreezeGenealogy: (workOrderId: string, parentSerial: string) => Promise<void> | void;
}

function formatChildRef(ref: MesGenealogyLinkDto["child_lot_or_serial"]): string {
  if (typeof ref === "string") return ref;
  if (ref.lot) return `Lot ${ref.lot}`;
  if (ref.serial) return `S/N ${ref.serial}`;
  return JSON.stringify(ref);
}

export function GenealogyQaPanel({
  workOrders,
  gates,
  quarantineIntents,
  genealogyLinks,
  frozenAsBuilt,
  canMeasureQa,
  canUnlockQa,
  canBindGenealogy,
  busy,
  onRecordQa,
  onUnlockGate,
  onBindGenealogy,
  onFreezeGenealogy,
}: GenealogyQaPanelProps) {
  const defaultWo = workOrders[0];
  const [qaWo, setQaWo] = useState(defaultWo?.workOrderId ?? "");
  const [qaSeq, setQaSeq] = useState(String(defaultWo?.operations[0]?.seq ?? 10));
  const [qaStation, setQaStation] = useState(defaultWo?.operations[0]?.stationId ?? "ST-QA-1");
  const [qaPlan, setQaPlan] = useState("IP-STD-01");
  const [qaChar, setQaChar] = useState("Bore Diameter");
  const [qaMeasured, setQaMeasured] = useState("25.00");
  const [qaNominal, setQaNominal] = useState("25.00");
  const [qaTol, setQaTol] = useState("0.05");

  const [genWo, setGenWo] = useState(defaultWo?.workOrderId ?? "");
  const [parentSerial, setParentSerial] = useState(defaultWo ? `${defaultWo.partId}-001` : "SN-001");
  const [componentPart, setComponentPart] = useState(defaultWo?.components[0]?.part_id ?? "AL6061-PLATE");
  const [childLot, setChildLot] = useState("HT-6061-9921");
  const [solidName, setSolidName] = useState("base_plate");

  return (
    <div className="shop-split-grid">
      <section className="shop-section-box" aria-labelledby="shop-qa-gates-heading">
        <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between" }}>
          <h3 id="shop-qa-gates-heading">In-Process QA &amp; MRB Gates</h3>
          <span className="shop-status-pill" data-tone={gates.some(g => g.blocked) ? "err" : "ok"}>
            {gates.filter(g => g.blocked).length} blocked
          </span>
        </div>

        {gates.length === 0 ? (
          <p style={{ margin: 0, fontSize: 13, color: "var(--ink-muted)" }}>
            No QA gates triggered yet. Record a station measurement below.
          </p>
        ) : (
          <div className="table-wrap">
            <table className="data-table">
              <thead>
                <tr>
                  <th>Order / Op</th>
                  <th>Gate</th>
                  <th style={{ textAlign: "right" }}>Action</th>
                </tr>
              </thead>
              <tbody>
                {gates.map(gate => (
                  <tr key={`${gate.work_order_id}:${gate.routing_step_seq}:${gate.parent_serial ?? ""}`}>
                    <td>
                      <strong>{gate.work_order_id}</strong> · OP{gate.routing_step_seq}
                      {gate.parent_serial && <div style={{ fontSize: 12, color: "var(--ink-muted)" }}>S/N {gate.parent_serial}</div>}
                    </td>
                    <td>
                      {gate.blocked ? (
                        <span className="shop-status-pill" data-tone="err">
                          <ShieldAlert size={12} /> BlockedByNcr ({gate.blocking_ncr_id ?? "NCR"})
                        </span>
                      ) : (
                        <span className="shop-status-pill" data-tone="ok">
                          <ShieldCheck size={12} /> Open
                        </span>
                      )}
                    </td>
                    <td style={{ textAlign: "right" }}>
                      {gate.blocked && canUnlockQa && (
                        <button type="button" className="btn" disabled={busy} onClick={() => void onUnlockGate(gate)}>
                          <LockOpen size={13} /> MRB Unlock
                        </button>
                      )}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}

        {quarantineIntents.length > 0 && (
          <p style={{ margin: 0, fontSize: 12, color: "var(--warn-ink)" }}>
            {quarantineIntents.length} quarantine intent(s) staged for MRB disposition.
          </p>
        )}

        {canMeasureQa && (
          <form
            style={{ display: "grid", gap: 10, paddingTop: 10, borderTop: "1px solid var(--line-subtle)" }}
            onSubmit={e => {
              e.preventDefault();
              void onRecordQa({
                station_id: qaStation.trim() || "ST-QA-1",
                work_order_id: qaWo.trim() || defaultWo?.workOrderId || "",
                routing_step_seq: Number(qaSeq) || 10,
                plan_id: qaPlan.trim() || "IP-STD-01",
                characteristic: qaChar.trim() || "Dimension",
                measured_value: qaMeasured,
                nominal: qaNominal,
                tol_plus: qaTol,
                tol_minus: qaTol,
              });
            }}
          >
            <strong style={{ fontSize: 13 }}>Record station measurement</strong>
            <div className="shop-form-grid">
              <label>
                Work order
                <input type="text" className="input" value={qaWo} onChange={e => setQaWo(e.target.value)} />
              </label>
              <label>
                Op seq
                <input type="number" className="input" value={qaSeq} onChange={e => setQaSeq(e.target.value)} />
              </label>
              <label>
                Station
                <input type="text" className="input" value={qaStation} onChange={e => setQaStation(e.target.value)} />
              </label>
              <label>
                Inspection plan
                <input type="text" className="input" value={qaPlan} onChange={e => setQaPlan(e.target.value)} />
              </label>
              <label>
                Characteristic
                <input type="text" className="input" value={qaChar} onChange={e => setQaChar(e.target.value)} />
              </label>
              <label>
                Measured value
                <input type="number" step="any" className="input" value={qaMeasured} onChange={e => setQaMeasured(e.target.value)} />
              </label>
              <label>
                Nominal
                <input type="number" step="any" className="input" value={qaNominal} onChange={e => setQaNominal(e.target.value)} />
              </label>
              <label>
                ± Tolerance
                <input type="number" step="any" className="input" value={qaTol} onChange={e => setQaTol(e.target.value)} />
              </label>
            </div>
            <div>
              <button type="submit" className="btn btn-primary" disabled={busy || !qaWo.trim()}>
                Record measurement
              </button>
            </div>
          </form>
        )}
      </section>

      <section className="shop-section-box" aria-labelledby="shop-genealogy-heading">
        <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between" }}>
          <h3 id="shop-genealogy-heading">Serial &amp; Lot Genealogy</h3>
          <span className="shop-status-pill">{frozenAsBuilt.length} frozen As-Built</span>
        </div>

        {genealogyLinks.length === 0 ? (
          <p style={{ margin: 0, fontSize: 13, color: "var(--ink-muted)" }}>
            Scan a child component lot or serial below to bind it to a serialized parent unit.
          </p>
        ) : (
          <div className="table-wrap">
            <table className="data-table">
              <thead>
                <tr>
                  <th>Parent S/N</th>
                  <th>Component</th>
                  <th>Child Lot / S/N</th>
                  <th>Solid</th>
                </tr>
              </thead>
              <tbody>
                {genealogyLinks.map((link, idx) => (
                  <tr key={`${link.parent_serial}-${link.component_part}-${idx}`}>
                    <td><strong>{link.parent_serial}</strong></td>
                    <td>{link.component_part}</td>
                    <td>{formatChildRef(link.child_lot_or_serial)}</td>
                    <td style={{ color: "var(--ink-muted)" }}>{link.solid_name}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}

        {canBindGenealogy && (
          <form
            style={{ display: "grid", gap: 10, paddingTop: 10, borderTop: "1px solid var(--line-subtle)" }}
            onSubmit={e => {
              e.preventDefault();
              void onBindGenealogy({
                work_order_id: genWo.trim() || defaultWo?.workOrderId || "",
                parent_serial: parentSerial.trim(),
                component_part: componentPart.trim(),
                lot_or_serial: childLot.trim(),
                qty: "1",
                solid_name: solidName.trim() || "assembly",
              });
            }}
          >
            <strong style={{ fontSize: 13 }}>Bind component scan</strong>
            <div className="shop-form-grid">
              <label>
                Work order
                <input type="text" className="input" value={genWo} onChange={e => setGenWo(e.target.value)} />
              </label>
              <label>
                Parent serial
                <input type="text" className="input" value={parentSerial} onChange={e => setParentSerial(e.target.value)} />
              </label>
              <label>
                Component part
                <input type="text" className="input" value={componentPart} onChange={e => setComponentPart(e.target.value)} />
              </label>
              <label>
                Child lot / serial
                <input type="text" className="input" value={childLot} onChange={e => setChildLot(e.target.value)} />
              </label>
              <label className="shop-form-span">
                CAD solid name
                <input type="text" className="input" value={solidName} onChange={e => setSolidName(e.target.value)} />
              </label>
            </div>
            <div style={{ display: "flex", flexWrap: "wrap", gap: 8 }}>
              <button type="submit" className="btn btn-primary" disabled={busy || !parentSerial.trim() || !componentPart.trim()}>
                <QrCode size={14} /> Bind scan
              </button>
              <button
                type="button"
                className="btn"
                disabled={busy || !genWo.trim() || !parentSerial.trim()}
                onClick={() => void onFreezeGenealogy(genWo.trim(), parentSerial.trim())}
              >
                <Snowflake size={14} /> Freeze As-Built
              </button>
            </div>
          </form>
        )}
      </section>
    </div>
  );
}
