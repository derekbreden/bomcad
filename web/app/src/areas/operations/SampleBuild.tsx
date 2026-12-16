import { useState } from "react";
import { skipToken, useQuery, useQueryClient } from "@tanstack/react-query";
import { Check, Hammer } from "lucide-react";
import { inBrowserSample } from "../../lib/browserSample";
import { countOf, formatMoney, formatSignedMoney } from "../../lib/format";
import { useAppState } from "../../state/AppStateContext";
import type { SalesOrderRecord, StockMovementDto } from "../../types/domain";
import { finishBuild, orderBuild, receiveBuildPart, validCost, type BuildPart } from "./orderBuild";
import { MaterialTrace } from "./MaterialTrace";
import { ShopLayout } from "./ShopLayout";
import "./orderBuild.css";

function Receipt({ part, keep, toggle, receive }: {
  part: BuildPart;
  keep: boolean;
  toggle: () => void;
  receive: (quantity: number, price: string) => void;
}) {
  const { item, reserve, replenish, shortage } = part;
  const cost = Number(item.standard_unit_cost_6dp);
  const [price, setPrice] = useState(cost > 0 ? cost.toFixed(6).replace(/(\.\d\d\d*?)0+$/, "$1") : "");
  const quantity = keep ? replenish : shortage;
  return <div className="build-receipt">
    {reserve > 0 && <label className="build-reserve">
      <input type="checkbox" checked={keep} onChange={toggle} />
      Keep {reserve} in safety stock
    </label>}
    {quantity > 0 && <div className="build-buy">
      <label>Unit cost
        <input className="input" inputMode="decimal" value={price} onChange={e => setPrice(e.target.value)} />
      </label>
      <span className="num">{validCost(price) ? formatMoney(quantity * Number(price)) : "Enter cost"}</span>
      <button type="button" className="btn btn-sm btn-primary" disabled={!validCost(price)}
        onClick={() => receive(quantity, price)}>Receive {quantity}</button>
    </div>}
  </div>;
}

function OrderBuild({ order }: { order: SalesOrderRecord }) {
  const { activeTenant } = useAppState();
  const client = useQueryClient();
  const [useReserve, setUseReserve] = useState(new Set<string>());
  const [error, setError] = useState("");
  const stock = useQuery({ queryKey: ["ops-multi-plant-stock", activeTenant, order.company], queryFn: skipToken });
  const movements = useQuery<{ movements: StockMovementDto[] }>({ queryKey: ["ledger-movements", activeTenant, ""], queryFn: skipToken });
  if (!stock.data || !movements.data) return null;
  let plan: ReturnType<typeof orderBuild>;
  try {
    plan = orderBuild(client, activeTenant, order);
  } catch (err) {
    return <div className="banner banner-warn" role="alert">{(err as Error).message}</div>;
  }
  const { parts, study, line, receipt } = plan;
  const units = countOf(study.quantity, "unit");
  const blocked = parts.some(p => (useReserve.has(p.item.id) ? p.shortage : p.replenish) > 0);
  function post(action: () => void) {
    setError("");
    try { action(); } catch (err) { setError((err as Error).message); }
  }
  return <section className="order-build" aria-label="Build for this order">
    <div className="build-heading">
      <h3>{receipt ? <><Check size={16} /> {units} built</> : <><Hammer size={16} /> Build revision {study.toRevision}</>}</h3>
      <span>{line.item_id}</span>
    </div>
    <ShopLayout order={order} study={study}/>
    {receipt ? <><p role="status">
      {formatMoney(receipt.total_value)} materials · {formatMoney(receipt.unit_cost)} each
      {study.materialCost != null && " · " + formatSignedMoney(Number(receipt.total_value) - study.materialCost) + " vs. estimate"}
    </p>
      <MaterialTrace study={study} actual={Number(receipt.total_value)} currency={order.currency}
        plant={order.plant_id} root={order.id} movements={movements.data.movements} />
    </> : <>
      <p>{units} · {study.partName}</p>
      <div className="build-lines">
        {parts.map(p => {
          const { id, name } = p.item;
          const keep = !useReserve.has(id);
          return <div className={p.nested ? "build-part build-child" : "build-part"} key={id}>
            <div className="build-part-info">
              <div><strong>{name}</strong>
                <span>{p.required} needed · {p.available} on hand{p.earlier > 0 && " · " + p.earlier + " committed"}</span>
              </div>
              {p.make > 0 ? <span>Make {p.make}</span> :
                p.shortage > 0 ? <span className="build-short">{p.shortage} short</span> :
                keep && p.replenish > 0 ? <span className="build-short">Uses reserve</span> :
                <span className="build-covered">Covered</span>}
            </div>
            {p.replenish > 0 && <Receipt part={p} keep={keep} toggle={() => {
              const next = new Set(useReserve);
              if (keep) next.add(id); else next.delete(id);
              setUseReserve(next);
            }} receive={(qty, price) => post(() => receiveBuildPart(client, activeTenant, order, id, qty, price))} />}
          </div>;
        })}
      </div>
      {error && <p role="alert">{error}</p>}
      <button type="button" className="btn btn-primary" disabled={blocked}
        onClick={() => post(() => finishBuild(client, activeTenant, order, useReserve))}>Build {units}</button>
    </>}
  </section>;
}

export function SampleBuild({ order }: { order: SalesOrderRecord }) {
  if (!inBrowserSample || !order.lines[0]?.configuration_json?.study) return null;
  return <OrderBuild key={order.id} order={order} />;
}
