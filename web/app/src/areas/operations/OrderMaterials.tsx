import { useId, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { bomcadApi } from "../../api/client";
import { RecordLink } from "../../components/RecordLink";
import { formatMoney, todayIsoDate } from "../../lib/format";
import { useAppState } from "../../state/AppStateContext";
import type {
  BomRecord, ItemRecord, PirBreak, PurchaseOrderRecord, VendorRecord, WorkOrderComponentAvailability, WorkOrderRecord,
} from "../../types/domain";
import { materialQty } from "../engineering/buildPlan";
import { partNumber } from "./InventoryCount";
import { validCost } from "./orderBuild";
import { useCatalog } from "./useMaterialRecords";

export type Post = (action: () => Promise<unknown>) => void;
export interface ShelfPosition { plant: string; part_id: string; storage_location: string }

const quantity = (text: string) => /^\d+(\.\d+)?$/.test(text.trim());
const plain = (cost: string | number | undefined) => Number(cost) > 0
  ? Number(cost).toFixed(6).replace(/(\.\d\d\d*?)0+$/, "$1") : "";
const matches = (typed: string, ...names: (string | undefined)[]) =>
  !!typed && names.some(name => name?.trim().toLowerCase() === typed.toLowerCase());

function unused(base: string, taken: (code: string) => boolean) {
  let code = base;
  for (let n = 2; taken(code.toLowerCase()); n++) code = `${base}-${n}`;
  return code;
}

function supplierPrice(tiers: PirBreak[] | undefined, qty: number) {
  return tiers?.filter(tier => Number(tier.min_qty) <= qty && Number(tier.unit_price_6dp) > 0)
    .sort((a, b) => Number(b.min_qty) - Number(a.min_qty))[0]?.unit_price_6dp;
}

function openingCount(job: WorkOrderRecord, part: ItemRecord, qty: string, cost: string, location: string) {
  const place = location || "MAIN";
  return {
    movement_type: "561", company: job.company, plant: job.plant_id, part_id: part.id, storage_location: place,
    unit: part.base_unit, qty: qty.trim(), expected_on_hand: "0", expected_reserved: "0", unit_cost: cost,
    posting_date: todayIsoDate(), reference: "OPENING", reason: `Opening stock at ${place}`,
  };
}

/** The first build of an item asks what one is made from and keeps the answer as its bill of materials. */
export function MadeFrom({ job, name, unit, items, boms, positions, location, post }: {
  job: WorkOrderRecord;
  name: string;
  unit: string;
  items: ItemRecord[];
  boms: BomRecord[];
  positions: ShelfPosition[];
  location: string;
  post: Post;
}) {
  const { activeTenant: tenant } = useAppState();
  const list = useId();
  const [material, setMaterial] = useState("");
  const [per, setPer] = useState("1");
  const [cost, setCost] = useState("");
  const [onHand, setOnHand] = useState("");
  const typed = material.trim();
  const choices = items.filter(item => item.id !== job.item_id && item.kind !== "service" && item.kind !== "non_inventory");
  const known = choices.find(item => matches(typed, item.name, item.sku, item.id));
  const priced = Number(known?.standard_unit_cost_6dp) > 0;
  const counted = !!known && positions.some(p => p.part_id === known.id);
  const valid = !!typed && validCost(per) && (priced || validCost(cost)) && (counted || !onHand.trim() || quantity(onHand));
  const save = () => post(async () => {
    const part: ItemRecord = known ?? {
      id: unused(partNumber(typed) || "MATERIAL", code => items.some(item => item.id.toLowerCase() === code)),
      company: job.company, name: typed, kind: "purchased", base_unit: "ea",
      standard_unit_cost_6dp: cost.trim(), default_sell_price: "0", sku: "",
    };
    if (!known) await bomcadApi.createMaster(tenant, "items", { ...part, sku: part.id });
    await bomcadApi.createMaster(tenant, "boms", {
      id: unused("BOM-" + job.item_id, code => boms.some(bom => bom.id.toLowerCase() === code)),
      company: job.company, plant_id: job.plant_id, parent_item_id: job.item_id, revision: job.revision || "A",
      alt_bom: "", base_qty: "1",
      lines: [{ component_item_id: part.id, qty_per: per.trim(), unit: part.base_unit, component_scrap_pct: "0" }],
    });
    await bomcadApi.updateWorkOrderComponents(tenant, job.id, {
      company: job.company,
      components: [{
        part_id: part.id, description: part.name, unit: part.base_unit,
        qty_required: String(materialQty(Number(per) * Number(job.qty_ordered))),
      }],
    });
    if (!counted && Number(onHand) > 0) {
      await bomcadApi.postStockMovement(tenant, openingCount(job, part, onHand, priced ? part.standard_unit_cost_6dp : cost.trim(), location));
    }
  });
  return <form className="made-from" onSubmit={event => { event.preventDefault(); if (valid) save(); }}>
    <strong>What is one {name} made from?</strong>
    <div className="material-entry">
      <label>Material
        <input className="input" list={list} value={material} required onChange={event => setMaterial(event.target.value)} />
        <datalist id={list}>{choices.map(item => <option key={item.id} value={item.name} />)}</datalist>
      </label>
      <label>{unit === "ea" ? "Per piece" : `Per ${unit}`}
        <input className="input" inputMode="decimal" value={per} required onChange={event => setPer(event.target.value)} />
      </label>
      {!priced && <label>Cost each
        <input className="input" inputMode="decimal" value={cost} required onChange={event => setCost(event.target.value)} />
      </label>}
      {!counted && <label>On hand
        <input className="input" inputMode="decimal" value={onHand} onChange={event => setOnHand(event.target.value)} />
      </label>}
    </div>
    <div className="build-buy">
      <span />
      <button type="submit" className="btn btn-primary" disabled={!valid}>Save materials</button>
    </div>
  </form>;
}

/** A part the company has never stocked gets its first count where the build needs it. */
export function CountMaterial({ item, job, location, post }: {
  item: ItemRecord;
  job: WorkOrderRecord;
  location: string;
  post: Post;
}) {
  const { activeTenant: tenant } = useAppState();
  const history = useQuery({
    queryKey: ["ledger-movements", tenant, job.company, item.id, "first"],
    queryFn: () => bomcadApi.getLedgerMovements(tenant, { company: job.company, part_id: item.id, limit: 1 }),
    retry: false,
  });
  const [onHand, setOnHand] = useState("");
  const priced = Number(item.standard_unit_cost_6dp) > 0;
  const [cost, setCost] = useState("");
  const valid = quantity(onHand) && Number(onHand) > 0 && (priced || validCost(cost));
  if (!history.data || history.data.movements.length > 0) return null;
  return <form className="build-buy" onSubmit={event => {
    event.preventDefault();
    if (valid) post(() => bomcadApi.postStockMovement(tenant,
      openingCount(job, item, onHand, priced ? item.standard_unit_cost_6dp : cost.trim(), location)));
  }}>
    <label>On hand
      <input className="input" inputMode="decimal" value={onHand} onChange={event => setOnHand(event.target.value)} />
    </label>
    {!priced && <label>Cost each
      <input className="input" inputMode="decimal" value={cost} onChange={event => setCost(event.target.value)} />
    </label>}
    <button type="submit" className="btn btn-sm" disabled={!valid}>Count</button>
  </form>;
}

/** A shortage becomes a purchase order for this work order, at the price the item's usual supplier charges. */
export function BuyMaterial({ part, item, job, vendors, currency, post }: {
  part: WorkOrderComponentAvailability;
  item: ItemRecord;
  job: WorkOrderRecord;
  vendors: VendorRecord[];
  currency: string;
  post: Post;
}) {
  const { activeTenant: tenant } = useAppState();
  const list = useId();
  const settings = item.plant_mrp?.[job.plant_id];
  const reserve = part.unit === item.base_unit ? Number(settings?.safety_stock ?? 0) : 0;
  const short = Number(part.shortfall);
  const usual = vendors.find(vendor => vendor.id === settings?.preferred_vendor_id);
  const [amount, setAmount] = useState(String(materialQty(short + reserve)));
  const [supplier, setSupplier] = useState(usual?.name ?? "");
  const [price, setPrice] = useState(() =>
    plain((usual && supplierPrice(settings?.pir_price_breaks, short + reserve)) || item.standard_unit_cost_6dp));
  const typed = supplier.trim();
  const known = vendors.find(vendor => matches(typed, vendor.name, vendor.code, vendor.id));
  const valid = !!typed && validCost(price) && validCost(amount);
  const buy = () => post(async () => {
    let vendor = known?.id;
    if (!vendor) {
      vendor = unused("V-" + (partNumber(typed) || "SUPPLIER"), code => vendors.some(row => row.id.toLowerCase() === code));
      await bomcadApi.createMaster(tenant, "vendors", {
        id: vendor, company: job.company, code: vendor, name: typed, currency, payment_terms_days: 30,
      });
    }
    await bomcadApi.createProcurePurchaseOrder(tenant, {
      company: job.company, plant_id: job.plant_id, vendor_id: vendor,
      lines: [{
        item_id: part.part_id, description: item.name, qty_ordered: amount, unit: part.unit,
        unit_cost: price.trim(), work_order_id: job.id, required_date: job.start_date,
      }],
    });
  });
  return <form className="build-receipt" onSubmit={event => { event.preventDefault(); if (valid) buy(); }}>
    {reserve > 0 && <label className="build-reserve">
      <input type="checkbox" checked={Number(amount) >= short + reserve}
        onChange={event => setAmount(String(materialQty(short + (event.target.checked ? reserve : 0))))} />
      Keep {reserve} in safety stock
    </label>}
    <div className="material-entry">
      <label>Supplier
        <input className="input" list={list} value={supplier} onChange={event => setSupplier(event.target.value)} />
        <datalist id={list}>{vendors.map(vendor => <option key={vendor.id} value={vendor.name} />)}</datalist>
      </label>
      <label>Price each
        <input className="input" inputMode="decimal" value={price} onChange={event => setPrice(event.target.value)} />
      </label>
    </div>
    <div className="build-buy">
      <span>{valid && formatMoney(Number(amount) * Number(price), currency)}</span>
      <button type="submit" className="btn btn-primary" disabled={!valid}>Buy {amount}</button>
    </div>
  </form>;
}

/** Parts on order for the build arrive from the order itself, against their purchase order. */
export function ReceivePurchase({ part, job, vendors, location, canPost, post }: {
  part: WorkOrderComponentAvailability & { next_po_id: string };
  job: WorkOrderRecord;
  vendors: VendorRecord[];
  location: string;
  canPost: boolean;
  post: Post;
}) {
  const { activeTenant: tenant } = useAppState();
  const orders = useCatalog<PurchaseOrderRecord>(tenant, "purchase-orders", true);
  const order = orders.data?.find(row => row.id === part.next_po_id);
  const lines = order?.lines.filter(line => line.item_id === part.part_id &&
    Number(line.qty_ordered) > Number(line.qty_received ?? 0)) ?? [];
  const open = (line: (typeof lines)[number]) => materialQty(Number(line.qty_ordered) - Number(line.qty_received ?? 0));
  const arriving = materialQty(lines.reduce((sum, line) => sum + open(line), 0));
  const supplier = vendors.find(vendor => vendor.id === order?.vendor_id)?.name;
  return <div className="build-buy">
    <span>{part.incoming_qty} incoming · <RecordLink kind="purchase_order" id={part.next_po_id} />{supplier && " · " + supplier}</span>
    {canPost && arriving > 0 && order && <button type="button" className="btn btn-primary" onClick={() => post(() =>
      bomcadApi.receivePurchaseOrder(tenant, order.id, {
        company: job.company, posting_date: todayIsoDate(), ...(location ? { storage_location: location } : {}),
        lines: lines.map(line => ({ po_line_no: line.line_no, quantity_received: String(open(line)) })),
      }))}>Receive {arriving}</button>}
  </div>;
}
