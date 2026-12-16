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
    supply(["master-plants", slug], records.plants);
    supply(["ledger-stock", slug], records.ledger);
    supply(["ledger-movements", slug, ""], {company: code, movements: [], count: 0});
    supply(["ops-multi-plant-stock", slug, code], records.stock);
  }

  const monitor = sampleCompanies.hardware_d2c;
  const ranchAddress = {street: "1902 Loop 289 W", city: "Lubbock", state: "TX", postal_code: "79416", country_iso2: "US"};
  const customer = {
    company: monitor.code, id: "C-RANCH", code: "C-RANCH", name: "High Plains Ranch Supply",
    email: "ap@highplainsranch.example", payment_terms_days: 30, credit_limit: "25000",
    billing_address: ranchAddress, shipping_address: ranchAddress,
  };
  supply(["master-customers-cpq", monitor.slug], {items: [{id: customer.id, version: 1, data: customer}]});
  supply(["sales-quotes", monitor.slug, monitor.code], {quotes: []});
  client.setQueryDefaults(["sales-sample-stock", monitor.slug], { gcTime: Infinity });
  client.setQueryData(["sales-sample-stock", monitor.slug], {});
  supply(["master-sales-orders", monitor.slug], {items: []});
  supply(["sales-orders-readiness", monitor.slug, monitor.code], {
    company: monitor.code, by_order: {}, open_orders: 0, open_order_value: "0.00", needs_attention: 0, ready_to_ship: 0,
  });
  client.setQueryDefaults(["sales-order-diagnostics", monitor.slug], { gcTime: Infinity });
  supply(["master", monitor.slug, "boms"], sunpulse.boms);
  supply(["tenant-files", monitor.slug], sunpulse.files);
  for (const [part, uses] of Object.entries(sunpulse.uses)) {
    supply(["item-where-used", monitor.slug, part, monitor.code], uses);
  }

  const factory = sampleCompanies.enterprise_mfg.slug;
  for (const name of ["companies", "vendors", "purchase-orders", "work-orders"] as const) {
    supply(["master", factory, name], midwest[name]);
  }
  supply(["mrp-md04", factory], midwest.supply);
  supply(["mrp-md07", factory], midwest.exceptions);
  loadSalesRecords(client, factory, sampleCompanies.enterprise_mfg.code);
}
