import { useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { bomcadApi, formatApiError } from "../../../api/client";
import { invalidateProduction } from "../../../api/invalidateWorkOrders";
import { formatMoney } from "../../../lib/format";
import { ReceiveFrame, type ReceiverProps } from "../../../receive/frame";
import { useAppState, useCapabilities } from "../../../state/AppStateContext";
import { useCompanyPlant } from "../companyPlant";
import {
  buildMappedPartRollups,
  formatDurationMinutes,
  printCostShops,
  type PrintCostWorkspace,
} from "../printCost/printCostWork";

/**
 * Brings a local 3D print ledger into a Bomcad company: registers printers as work centers,
 * filaments as purchased kg materials with unit costs, and mapped parts with their print routings.
 */
export function PrintShopReceiver({ work, tenant, company, finish }: ReceiverProps<PrintCostWorkspace>) {
  const { navigate } = useAppState();
  const caps = useCapabilities();
  const client = useQueryClient();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const { plant, pending } = useCompanyPlant(tenant, company.code);

  const ws = work.draft;
  const parts = buildMappedPartRollups(ws);
  const canBring = (caps.can_edit_engineering_master || caps.can_release_production) && !caps.is_agent;

  async function bringIn() {
    if (busy || pending) return;
    setBusy(true);
    setError("");
    try {
      for (const printer of ws.printers) {
        await bomcadApi.createMaster(tenant, "work-centers", {
          id: printer.id,
          company: company.code,
          plant_id: plant,
          code: printer.id,
          name: printer.name,
          daily_capacity_minutes: 960,
          shifts_per_day: 2,
          labor_rate_per_hr: printer.setupRatePerHr.toFixed(2),
          machine_overhead_rate_per_hr: printer.machineRatePerHr.toFixed(2),
        });
      }

      for (const fil of ws.filaments) {
        const unitCost = fil.pricePerKg && fil.pricePerKg > 0 ? fil.pricePerKg : 0;
        await bomcadApi.createMaster(tenant, "items", {
          id: fil.id,
          company: company.code,
          sku: fil.id,
          name: fil.productName || `${fil.label} (${fil.material})`,
          description: [fil.vendor, fil.series, fil.productUrl].filter(Boolean).join(" · "),
          kind: "purchased",
          base_unit: "kg",
          standard_unit_cost_6dp: unitCost.toFixed(6),
          default_sell_price: "0.00",
        });
      }

      const defaultWc = ws.printers[0]?.id ?? "WC-3DP-01";
      for (const part of parts) {
        await bomcadApi.createMaster(tenant, "items", {
          id: part.partId,
          company: company.code,
          sku: part.partId,
          name: part.partName,
          description: `3D printed part (${part.sampleFilename})`,
          kind: "manufactured",
          base_unit: "ea",
          standard_unit_cost_6dp: part.unitCost.toFixed(6),
          default_sell_price: (part.unitCost * 1.5).toFixed(2),
        });
        await bomcadApi.createMaster(tenant, "routings", {
          id: `RTG-${part.partId}`,
          company: company.code,
          part_id: part.partId,
          revision: "A",
          ops: [
            {
              op_seq: 10,
              name: part.routingOp,
              work_center_id: defaultWc,
              setup_minutes: String(part.setupMinutes),
              run_minutes_per_unit: String(part.avgRunMinutes),
            },
          ],
        });
      }

      await invalidateProduction(client, tenant);
      await Promise.all([
        client.invalidateQueries({ queryKey: ["master", tenant, "work-centers"] }),
        client.invalidateQueries({ queryKey: ["master", tenant, "items"] }),
        client.invalidateQueries({ queryKey: ["master", tenant, "routings"] }),
      ]);
      navigate(parts.length > 0 ? "ops.mes" : "eng.materials");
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
          {busy ? "Importing print shop…" : "Import printers, filaments & parts"}
        </button>
      )}
    >
      <section className="receive-summary" aria-label="3D print ledger">
        <h3>{printCostShops.title(ws)}</h3>
        <p className="cell-muted">
          {ws.printers.length} printer{ws.printers.length === 1 ? "" : "s"} · {ws.filaments.length} filament{ws.filaments.length === 1 ? "" : "s"} · {ws.runs.length} logged runs · {parts.length} mapped part{parts.length === 1 ? "" : "s"}
        </p>
      </section>

      {error && <p className="banner banner-error" role="alert">{error}</p>}

      {ws.filaments.length > 0 && (
        <div className="table-wrap">
          <table className="data-table stack-on-phone">
            <thead>
              <tr>
                <th>Filament</th>
                <th>Material</th>
                <th style={{ textAlign: "right" }}>Used</th>
                <th style={{ textAlign: "right" }}>Unit cost / kg</th>
              </tr>
            </thead>
            <tbody>
              {ws.filaments.map(fil => (
                <tr key={fil.id}>
                  <td><strong>{fil.productName || fil.label}</strong></td>
                  <td>{fil.material}</td>
                  <td style={{ textAlign: "right" }}>{(fil.usedGrams / 1000).toFixed(2)} kg</td>
                  <td style={{ textAlign: "right" }}>
                    {fil.pricePerKg ? formatMoney(fil.pricePerKg) : "Unpriced"}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}

      {parts.length > 0 && (
        <div className="table-wrap">
          <table className="data-table stack-on-phone">
            <thead>
              <tr>
                <th>Part</th>
                <th>Routing Op</th>
                <th style={{ textAlign: "right" }}>Avg run / Setup</th>
                <th style={{ textAlign: "right" }}>Unit cost</th>
              </tr>
            </thead>
            <tbody>
              {parts.map(part => (
                <tr key={`${part.partId}-${part.routingOp}`}>
                  <td><strong>{part.partId}</strong> · {part.partName}</td>
                  <td>{part.routingOp}</td>
                  <td style={{ textAlign: "right" }}>{formatDurationMinutes(part.avgRunMinutes)} / {part.setupMinutes}m</td>
                  <td style={{ textAlign: "right" }}>{formatMoney(part.unitCost)}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
    </ReceiveFrame>
  );
}
