import { Clock3 } from "lucide-react";
import { countOf, formatMoney } from "../../lib/format";
import { durationLabel, machineCost, savedMachine, type MachineTime } from "./machineTime";
import "./machining.css";

export interface TimeFields {
  time?: MachineTime;
  onTime: (value?: MachineTime) => void;
}

export function MachiningFields({ time, onTime, quantity, fixed }: TimeFields & {
  quantity?: number; fixed: string;
}) {
  if (!time) return <button type="button" className="btn-link machine-start"
    onClick={() => onTime({ setupMinutes: "", cycleMinutes: "", hourlyRate: "" })}>
    <Clock3 size={14}/> Add machine time
  </button>;
  const estimate = machineCost(quantity ?? 1, fixed, time);
  return <div className="machine-time" role="group" aria-label="Machine time">
    <div className="machine-title">
      <b>Machine time</b>
      <button type="button" className="btn-link" aria-label="Remove machine time" onClick={() => onTime()}>Remove</button>
    </div>
    <div className="machine-inputs">
      <label>Setup min<input className="input" inputMode="decimal" placeholder="Once" value={time.setupMinutes}
        onChange={e => onTime({ ...time, setupMinutes: e.target.value })}/></label>
      <label>Min per unit<input className="input" inputMode="decimal" placeholder="Cycle" value={time.cycleMinutes}
        onChange={e => onTime({ ...time, cycleMinutes: e.target.value })}/></label>
      <label>Rate $/hr<input className="input" inputMode="decimal" placeholder="0.00" value={time.hourlyRate}
        onChange={e => onTime({ ...time, hourlyRate: e.target.value })}/></label>
    </div>
    <div className="machine-result" aria-live="polite">
      {estimate ? quantity != null ?
        <>{durationLabel(estimate.minutes)} for {quantity} · {formatMoney(estimate.charge)} machining</>
        : "One setup per batch. The rate applies to setup and cycle time."
        : "Enter setup or cycle time in minutes and an hourly rate. Use up to three decimals for minutes and two for costs."}
    </div>
  </div>;
}

type PricedLine = { qty: string; configuration_json?: Record<string, unknown> | null };

export function MachineSummary({ lines }: { lines: PricedLine[] }) {
  const entries = lines.flatMap(line => {
    const time = savedMachine(line.configuration_json);
    if (!time) return [];
    const estimate = machineCost(Number(line.qty), time.fixedCost, time);
    if (!estimate || estimate.total !== Number(line.configuration_json?.additional_batch_cost)) return [];
    return [{ ...estimate, quantity: line.qty }];
  });
  const terms = entries[0]?.estimate;
  if (!terms) return null;
  return <details className="sq-study" aria-label="Internal machining estimate">
    <summary>Machine time · Internal</summary>
    <div className="machine-summary">
      <small>{terms.setupMinutes} min setup + {terms.cycleMinutes} min per unit at {formatMoney(terms.hourlyRate)}/hr</small>
      {Number(terms.fixedCost) > 0 && <small>Other fixed costs · {formatMoney(terms.fixedCost)}</small>}
      <dl>{entries.map(row => <div key={row.quantity}>
        <dt>{countOf(Number(row.quantity), "unit")} · {durationLabel(row.minutes)}</dt><dd>{formatMoney(row.charge)}</dd>
      </div>)}</dl>
    </div>
  </details>;
}
