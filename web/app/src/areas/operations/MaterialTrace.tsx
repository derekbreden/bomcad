import { useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { bomcadApi, formatApiError } from "../../api/client";
import { formatMoney, formatSignedMoney } from "../../lib/format";
import type { StockMovementDto, WorkOrderRecord } from "../../types/domain";
import type { QuoteStudy } from "../engineering/quoteStudy";
import { traceMaterials } from "./traceMaterials";

type Props = {
  study: QuoteStudy;
  actual: number;
  currency: string;
  plant: string;
  root: string;
} & ({ jobs: WorkOrderRecord[]; movements?: never } | { movements: StockMovementDto[]; jobs?: never });

function MaterialDetail({ study, actual, currency, plant, root, jobs, movements }: Props) {
  const ledger = useQuery({
    queryKey: ["ledger-movements", study.tenant, study.company, plant, jobs?.map(job => job.id)],
    enabled: !!jobs, retry: false,
    queryFn: async () => {
      const batches = await Promise.all((jobs ?? []).map(async job => {
        const batch = await bomcadApi.getLedgerMovements(study.tenant, {
          company: study.company, plant, order_id: job.id, limit: 1000,
        });
        return batch.movements.filter(m => m.order_id === job.id);
      }));
      return batches.flat();
    },
  });
  if (ledger.error) return <p role="alert">{formatApiError(ledger.error).message}</p>;
  const lines = movements ?? ledger.data;
  if (!lines) return <p role="status">Checking material issues…</p>;
  const { rows, complete, quoted, difference } = traceMaterials(study, currency, actual, root, plant, lines, jobs);
  const money = (n: number) => formatMoney(n, currency);
  return <section className="material-trace" aria-label="Material costs">
    {study.materialCost != null && <h4>Quote estimate <span>{money(study.materialCost)}</span></h4>}
    {quoted.map(part => <div key={part.id + part.unit}>
      <span>{part.name}<small>{part.quotedQty} {part.unit} × {part.unitCost == null ? "Unpriced" : money(part.unitCost)}</small></span>
      {part.unitCost != null && <span>{money(part.quotedQty * part.unitCost)}</span>}
    </div>)}
    <h4>Materials used <span>{money(actual)}</span></h4>
    {rows.map(({ movement: m, name, qty, cost, standard }) => <div key={m.id}>
      <span>{name}
        <small>{qty} {m.unit} × {formatMoney(m.unit_cost, m.currency)}
          {difference && money(standard) !== money(cost) && " · " + formatSignedMoney(cost - standard, currency) + " vs. standard"}</small>
        <small>{[m.order_id, m.lot_id && "Lot " + m.lot_id, m.sloc].filter(Boolean).join(" · ")}</small>
      </span>
      <span>{formatMoney(cost, m.currency)}</span>
    </div>)}
    {!complete && <p>The available stock entries don’t account for the full material cost.</p>}
    {difference && <footer>
      {difference.mix !== 0 && <div>Parts and quantities at quoted rates<span>{formatSignedMoney(difference.mix, currency)}</span></div>}
      {difference.prices !== 0 && <div>Unit cost differences<span>{formatSignedMoney(difference.prices, currency)}</span></div>}
      <h4>Materials vs. estimate <span>{formatSignedMoney(difference.mix + difference.prices, currency)}</span></h4>
    </footer>}
  </section>;
}

export function MaterialTrace(props: Props) {
  const [open, setOpen] = useState(false);
  return <>
    <button className="btn-link build-trace" type="button" aria-expanded={open} onClick={() => setOpen(!open)}>
      {open ? "Hide material costs" : "Trace material costs"}
    </button>
    {open && <MaterialDetail {...props}/>}
  </>;
}
