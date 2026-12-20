import products from "../../../../crates/samples/src/bike_shop.json";
import service from "../../../../crates/samples/src/service_board.json";
import { recordSampleMovement } from "../areas/operations/InventorySample";
import { loadSalesRecords } from "../areas/operations/SalesSample";
import { estimateRequestKind, estimateRequestsKey } from "../areas/operations/SalesQuoteModel";
import { dayAfter } from "../areas/issues/visitDates";
import type { QueryClient } from "@tanstack/react-query";
import { sampleCompanies } from "../lib/studios";
import { personalStockCompany } from "../lib/browserSample";
import { todayIsoDate } from "../lib/format";
import sunpulse from "./sunpulse.json";
import midwest from "./midwest.json";
import { loadRedstoneShopSample } from "./redstoneShopSample";

export function loadBrowserRecords(client: QueryClient) {
  function supply(key: string[], data: unknown) {
    client.setQueryDefaults(key, { initialData: data, staleTime: Infinity, gcTime: Infinity });
  }

  const own = personalStockCompany;
  const shop = { company: own.code, plant_id: "US01-01", name: "Your shop",
    country_iso2: "US", timezone: "America/Chicago", calendar_code: "STD" };
  const shops = { items: [{ id: shop.plant_id, version: 1, data: shop }] };
  for (const name of ["items", "boms", "vendors", "purchase-orders", "work-orders"]) {
    supply(["master", own.slug, name], { items: [], total: 0 });
  }
  supply(["master", own.slug, "plants"], shops);
  supply(["master-plants", own.slug], shops);
  supply(["ledger-stock", own.slug], { company: own.code, positions: [], total_value: "0.00", unrestricted_value: "0.00" });
  supply(["ledger-movements", own.slug, ""], { company: own.code, movements: [], count: 0 });
  supply(["ops-multi-plant-stock", own.slug, own.code], { company: own.code, plants: [shop], parts: [] });
  supply(["master-customers-cpq", own.slug], { items: [] });
  supply(["master-sales-orders", own.slug], { items: [] });
  supply(["sales-orders-readiness", own.slug, own.code], {
    company: own.code, by_order: {}, open_orders: 0, open_order_value: "0.00", needs_attention: 0, ready_to_ship: 0,
  });
  supply(["sales-quotes", own.slug, own.code], { quotes: [] });
  client.setQueryDefaults(["sales-order-diagnostics", own.slug], { gcTime: Infinity });

  for (const [company, records] of [
    [sampleCompanies.hardware_d2c, sunpulse],
    [sampleCompanies.enterprise_mfg, midwest],
  ] as const) {
    const { slug, code } = company;
    supply(["master", slug, "items"], records.items);
    supply(["master", slug, "boms"], records.boms);
    for (const [part, uses] of Object.entries(records.uses)) {
      supply(["item-where-used", slug, part, code], uses);
    }
    supply(["master", slug, "plants"], records.plants);
    supply(["master-plants", slug], records.plants);
    supply(["ledger-stock", slug], records.ledger);
    supply(["ledger-movements", slug, ""], {company: code, movements: [], count: 0});
    supply(["ops-multi-plant-stock", slug, code], records.stock);
  }

  const localService = sampleCompanies.local_service;
  const serviceCustomer = { id: "CUST-101", name: service.visit.customer, payment_terms_days: 15 };
  const quoteDate = todayIsoDate();
  const serviceEstimate = {
    ...service.estimate, company: localService.code, customer_id: serviceCustomer.id,
    status: "draft", quote_date: quoteDate, valid_until: dayAfter(quoteDate, 30),
  };
  for (const { slug, code } of [sampleCompanies.smb_general, sampleCompanies.hardware_d2c, localService]) {
    supply(["sales-quotes", slug, code], {quotes: slug === localService.slug ? [serviceEstimate] : []});
    client.setQueryDefaults(["sales-sample-stock", slug], { gcTime: Infinity });
    client.setQueryData(["sales-sample-stock", slug], {});
    supply(["master-sales-orders", slug], {items: []});
    supply(["sales-orders-readiness", slug, code], {
      company: code, by_order: {}, open_orders: 0, open_order_value: "0.00", needs_attention: 0, ready_to_ship: 0,
    });
    client.setQueryDefaults(["sales-order-diagnostics", slug], { gcTime: Infinity });
  }
  supply(["master-customers-cpq", localService.slug], { items: [
    { id: serviceCustomer.id, version: 1, data: serviceCustomer },
  ] });
  supply(estimateRequestsKey(localService.slug, localService.code), [{
    id: "ACT-00001", kind: estimateRequestKind, customer_id: serviceCustomer.id, customer_name: serviceCustomer.name,
    subject: "Replace two sprinkler heads", follow_up_due_date: dayAfter(quoteDate, 2),
    summary: "Measure the spray radius along the walk before ordering the heads.",
  }]);
  const { slug, code } = sampleCompanies.smb_general;
  const plant = { company: code, plant_id: "US01-01", name: "Bike shop", country_iso2: "US", timezone: "America/Chicago", calendar_code: "STD" };
  const plants = { items: [{ id: plant.plant_id, version: 1, data: plant }] };
  supply(["master", slug, "plants"], plants);
  supply(["master-plants", slug], plants);
  supply(["master", slug, "items"], {items: []});
  supply(["master", slug, "boms"], {items: []});
  supply(["master-customers-cpq", slug], {items: []});
  supply(["ledger-stock", slug], {company: code, positions: [], total_value: "0.00", unrestricted_value: "0.00"});
  supply(["ledger-movements", slug, ""], {company: code, movements: [], count: 0});
  supply(["ops-multi-plant-stock", slug, code], { company: code, plants: [plant], parts: [] });
  if (!client.getQueryData(["master", slug, "items"])) {
    for (const { sku, name, location, quantity, cost, price } of products) {
      recordSampleMovement(client, {
        tenant: slug, company: code, plant: plant.plant_id, part: sku, name, unit: "ea", currency: "USD",
        difference: quantity, location, lot: "", price: cost, receipt: "PO-" + sku, reason: "Shop delivery",
        newItem: { id: sku, sku, name, company: code, base_unit: "ea", kind: "purchased",
          standard_unit_cost_6dp: cost, default_sell_price: price },
      });
    }
  }
  const monitor = sampleCompanies.hardware_d2c;
  const ranchAddress = {street: "1902 Loop 289 W", city: "Lubbock", state: "TX", postal_code: "79416", country_iso2: "US"};
  const customer = {
    company: monitor.code, id: "C-RANCH", code: "C-RANCH", name: "High Plains Ranch Supply",
    email: "ap@highplainsranch.example", payment_terms_days: 30, credit_limit: "25000",
    billing_address: ranchAddress, shipping_address: ranchAddress,
  };
  supply(["master-customers-cpq", monitor.slug], {items: [{id: customer.id, version: 1, data: customer}]});
  supply(["tenant-files", monitor.slug], sunpulse.files);

  const factory = sampleCompanies.enterprise_mfg.slug;
  for (const name of ["companies", "vendors", "purchase-orders", "work-orders"] as const) {
    supply(["master", factory, name], midwest[name]);
  }
  supply(["mrp-md04", factory], midwest.supply);
  supply(["mrp-md07", factory], midwest.exceptions);
  loadSalesRecords(client, factory, sampleCompanies.enterprise_mfg.code);
  loadRedstoneShopSample(client);
}
