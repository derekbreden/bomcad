import { useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { bomcadApi, formatApiError } from "../../../api/client";
import { invalidateProduction } from "../../../api/invalidateWorkOrders";
import { formatMoney, todayIsoDate } from "../../../lib/format";
import { emitNavHints } from "../../../lib/navHints";
import { ReceiveFrame, type ReceiverProps } from "../../../receive/frame";
import { useAppState, useCapabilities } from "../../../state/AppStateContext";
import { useCompanyPlant } from "../companyPlant";
import {
  batchTravelers,
  calculateBatchTraveler,
  formatDuration,
  type BatchTravelerFields,
} from "../guest/batchTravelerWork";

/**
 * Brings a standalone batch traveler into Bomcad Shop: saves its routing (preserving every step's
 * `min_send_ahead`), creates a work order with the batch quantity and quoted cost baseline, and
 * opens it on Today's Bench.
 */
export function ShopTravelerReceiver({ work, tenant, company, finish }: ReceiverProps<BatchTravelerFields>) {
  const { navigate } = useAppState();
  const caps = useCapabilities();
  const client = useQueryClient();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const { plant, pending } = useCompanyPlant(tenant, company.code);

  const fields = work.draft;
  const calc = calculateBatchTraveler(fields);
  const partId = (fields.partNumber.trim() || `JOB-${work.id.slice(-4)}`).toUpperCase();
  const routingId = `RTG-${partId}`;
  const canBring = caps.can_release_production && !caps.is_agent;

  async function bringIn() {
    if (busy || pending) return;
    setBusy(true);
    setError("");
    try {
      await bomcadApi.createMaster(tenant, "routings", {
        id: routingId,
        company: company.code,
        part_id: partId,
        revision: fields.revision.trim() || "A",
        ops: calc.operations.map(op => ({
          op_seq: op.seq,
          name: op.name,
          work_center_id: op.workCenter,
          setup_minutes: String(op.setupMinutes),
          run_minutes_per_unit: String(op.runMinutesPerUnit),
          ...(op.sendAheadQty > 0 && { min_send_ahead: String(op.sendAheadQty) }),
          ...(op.qaCheck && { inspection_plan_id: `IP-${partId}-OP${op.seq}` }),
        })),
      });

      const created = await bomcadApi.createWorkOrder(tenant, {
        company: company.code,
        plant_id: plant,
        item_id: partId,
        revision: fields.revision.trim() || "A",
        routing_id: routingId,
        qty_ordered: String(calc.qty),
        due_date: fields.dueDate || todayIsoDate(),
        description: batchTravelers.title(fields),
        quoted_total: calc.suggestedPriceTotal.toFixed(2),
        auto_release: true,
      });

      const woId = String((created.work_order as { id?: string } | undefined)?.id ?? created.id ?? "");
      await invalidateProduction(client, tenant);
      await client.invalidateQueries({ queryKey: ["master", tenant, "routings"] });
      emitNavHints({
        "bomcad.mes.tab": "bench",
        ...(woId && { "bomcad.mes.focusWorkOrderId": woId }),
      });
      navigate("ops.mes");
      finish();
    } catch (err) {
      setError(formatApiError(err).message);
      setBusy(false);
    }
  }

  return (
    <ReceiveFrame
      busy={busy}
      actions={!pending && canBring && (
        <button type="button" className="btn btn-primary" disabled={busy} onClick={() => void bringIn()}>
          {busy ? "Creating job…" : "Create routing & work order"}
        </button>
      )}
    >
      <section className="receive-summary" aria-label="Job traveler">
        <h3>{batchTravelers.title(fields)}</h3>
        <p className="cell-muted">
          {partId} Rev {fields.revision || "A"} · {calc.qty} pcs · {formatDuration(calc.overlappedTotalMin)} overlapped · Quoted baseline {formatMoney(calc.suggestedPriceTotal)}
        </p>
      </section>
      {error && <p className="banner banner-error" role="alert">{error}</p>}
      <div className="table-wrap">
        <table className="data-table stack-on-phone">
          <thead>
            <tr>
              <th>Op</th>
              <th>Operation</th>
              <th>Work Center</th>
              <th style={{ textAlign: "right" }}>Setup / Run</th>
              <th style={{ textAlign: "right" }}>Send-ahead</th>
            </tr>
          </thead>
          <tbody>
            {calc.operations.map(op => (
              <tr key={op.seq}>
                <td><strong>OP{op.seq}</strong></td>
                <td>{op.name}</td>
                <td>{op.workCenter}</td>
                <td style={{ textAlign: "right" }}>{op.setupMinutes}m / {op.runMinutesPerUnit}m</td>
                <td style={{ textAlign: "right" }}>{op.sendAheadQty > 0 ? `${op.sendAheadQty} pcs` : "Full batch"}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </ReceiveFrame>
  );
}
