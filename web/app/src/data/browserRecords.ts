import { loadSalesRecords } from "../areas/operations/SalesSample";
import type { QueryClient } from "@tanstack/react-query";
import { sampleCompanies } from "../lib/studios";
import sunpulse from "./sunpulse.json";
import midwest from "./midwest.json";

export function loadBrowserRecords(client: QueryClient) {
  function supply(key: string[], data: unknown) {
    client.setQueryDefaults(key, { initialData: data, staleTime: Infinity, gcTime: Infinity });
  }

  for (const [company, records] of [
    [sampleCompanies.hardware_d2c, sunpulse],
    [sampleCompanies.enterprise_mfg, midwest],
  ] as const) {
    const { slug, code } = company;
    supply(["master", slug, "items"], records.items);
    supply(["master", slug, "plants"], records.plants);
    supply(["ledger-stock", slug], records.ledger);
    supply(["ledger-movements", slug, ""], {company: code, movements: [], count: 0});
    supply(["ops-multi-plant-stock", slug, code], records.stock);
  }

  const monitor = sampleCompanies.hardware_d2c;
  supply(["master", monitor.slug, "boms"], sunpulse.boms);
  supply(["tenant-files", monitor.slug], sunpulse.files);
  for (const [part, uses] of Object.entries(sunpulse.uses)) {
    supply(["item-where-used", monitor.slug, part, monitor.code], uses);
  }

  const factory = sampleCompanies.enterprise_mfg.slug;
  for (const name of ["companies", "vendors", "purchase-orders", "work-orders"] as const) {
    supply(["master", factory, name], midwest[name]);
  }
  supply(["master-plants", factory], midwest.plants);
  supply(["mrp-md04", factory], midwest.supply);
  supply(["mrp-md07", factory], midwest.exceptions);
  loadSalesRecords(client, factory, sampleCompanies.enterprise_mfg.code);
}
