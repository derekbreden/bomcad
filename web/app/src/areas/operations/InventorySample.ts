import type { QueryClient } from "@tanstack/react-query";
import type { ItemRecord, StockMovementDto } from "../../types/domain";
import { refreshSampleSupply } from "./SalesSampleOrders";
import { todayIsoDate } from "../../lib/format";

interface SamplePosition {
  part_id: string;
  plant: string;
  storage_location: string;
  lot_id?: string | null;
  on_hand: string;
  total_value: string;
}

interface SampleLedger {
  positions: SamplePosition[];
  total_value: string;
  unrestricted_value: string;
}

interface SampleStock {
  plants: { name: string; plant_id: string }[];
  parts: { part_id: string }[];
}

interface Movement {
  tenant: string;
  company: string;
  currency: string;
  name: string;
  part: string;
  plant: string;
  location: string;
  lot: string;
  unit: string;
  price: string;
  difference: string;
  reason: string;
  newItem?: ItemRecord;
  receipt?: string;
}

export function recordSampleMovement(client: QueryClient, count: Movement) {
  const { tenant, company, part, plant, location, lot, name, unit, price, difference, newItem, receipt } = count;
  const catalogKey = ["master", tenant, "items"];
  const stockKey = ["ops-multi-plant-stock", tenant, company];
  const ledgerKey = ["ledger-stock", tenant];
  const historyKey = ["ledger-movements", tenant, ""];
  const catalog = client.getQueryData<{ items: { id: string }[] }>(catalogKey);
  const ledger = client.getQueryData<SampleLedger>(ledgerKey);
  const stock = client.getQueryData<SampleStock>(stockKey);
  const history = client.getQueryData<{ movements: StockMovementDto[] }>(historyKey)?.movements ?? [];
  if (!catalog || !ledger || !stock) throw new Error("Open Inventory again to load the sample company.");
  if (newItem ? catalog.items.some((row) => row.id === part) : !history.some((row) => row.part_id === part)) {
    throw new Error("Choose a part number of your own for the sample count.");
  }
  const matches = (p: SamplePosition) => p.part_id === part && p.plant === plant
    && p.storage_location === location && (p.lot_id ?? "") === lot;
  const prior = ledger.positions.find(matches);
  const quantity = String(Number((Number(prior?.on_hand ?? 0) + Number(difference)).toFixed(6)));
  const total = (receipt ? Number(prior?.total_value ?? 0) + Number(difference) * Number(price)
    : Number(quantity) * Number(price)).toFixed(2);
  const cost = receipt && Number(quantity) > 0 ? (Number(total) / Number(quantity)).toFixed(6) : price;
  const change = Number(total) - Number(prior?.total_value ?? 0);
  const positions = [...ledger.positions.filter((p) => !matches(p)), {
    kind: "standard", company, plant, part_id: part, storage_location: location,
    bucket: { kind: "unrestricted" }, lot_id: lot || null, base_unit: unit, serial_no: null,
    on_hand: quantity, reserved: "0", available: quantity, unit_cost: cost, total_value: total,
  }];
  const byPlant = stock.plants.map(({ plant_id, name }) => {
    const onHand = positions.filter((p) => p.part_id === part && p.plant === plant_id)
      .reduce((sum, p) => sum + Number(p.on_hand), 0).toString();
    return {
      plant_id, plant_name: name, unrestricted: onHand, available: onHand, net_atp: onHand,
      transferable_qty: onHand, quarantined: "0", reserved: "0", in_transit_in: "0",
      in_transit_out: "0", open_po_qty: "0", open_wo_qty: "0", open_demand_qty: "0", safety_stock: "0",
    };
  });
  const summary = {
    part_id: part, name, by_plant: byPlant, total_quarantined: "0", total_in_transit: "0",
    total_unrestricted: byPlant.reduce((sum, p) => sum + Number(p.unrestricted), 0).toString(),
    transfer_recommendations: [],
  };
  const movement: StockMovementDto = {
    id: `${receipt ? "RCV" : "COUNT"}-${history.length + 1}`, seq: history.length + 1, date: todayIsoDate(), recorded_at: new Date().toISOString(),
    movement_type: receipt ? "GoodsReceipt" : "CycleCountAdjustment",
    sap_code: receipt ? "101" : Number(difference) > 0 ? "701" : "702", part_id: part,
    plant, sloc: location, lot_id: lot || null, qty: difference, unit, unit_cost: price, total_value: Math.abs(change).toFixed(2),
    currency: count.currency, reference: receipt || "COUNT", reason: count.reason, actor: "Sample", reversed: false,
  };
  if (newItem) {
    const items = [...catalog.items, { id: part, data: newItem, version: 1, archived: false }];
    client.setQueryData(catalogKey, { ...catalog, items, total: items.length });
  }
  client.setQueryData(ledgerKey, {
    ...ledger, positions, unified_positions: positions, position_count: positions.length,
    total_value: (Number(ledger.total_value) + change).toFixed(2),
    unrestricted_value: (Number(ledger.unrestricted_value) + change).toFixed(2),
  });
  client.setQueryData(stockKey, { ...stock, parts: [...stock.parts.filter((p) => p.part_id !== part), summary] });
  client.setQueryData(historyKey, { company, movements: [movement, ...history], count: history.length + 1 });
  refreshSampleSupply(client, tenant, company);
}
