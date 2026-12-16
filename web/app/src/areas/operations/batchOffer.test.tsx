import { QueryClient } from "@tanstack/react-query";
import { cleanup, fireEvent, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { bomcadApi } from "../../api/client";
import { jsonResp, renderLive } from "../../test/liveView";
import type { QuoteLineRecord, QuoteQtyBreakOption, SalesOrderRecord } from "../../types/domain";
import type { QuoteStudy } from "../engineering/quoteStudy";
import { bidBatch, comparisons } from "./marginFacts";
import { SalesQuoteEditor } from "./SalesQuoteEditor";
import { sampleQuoteDocument } from "./SalesQuoteDocument";
import { recordSampleQuote, sampleQuoteOrder } from "./SalesSampleOrders";
import type { UnifiedQuoteRow } from "./SalesQuoteModel";

const tenant = "factory", company = "US01", customer = {id:"C1",name:"Northstar"};
const batches: QuoteStudy[] = [12,20,50].map((quantity,i) => ({
  tenant, company, plant:"A1", bomId:"BOM1", effectiveDate:"2026-12-01", partId:"METER", partName:"Meter", unit:"ea",
  fromRevision:"A", toRevision:"B", change:"Internal only", quantity, description:"Meter with two clips",
  unitPrice:["11.56","8.00","4.80"][i], targetMargin:25, additionalBatchCost:"60.00",
  materialCost:2 * quantity + 20, currentMaterialCost:quantity + 20,
  components:[{part_id:"CLIP",unit:"ea",qty_required:String(quantity * 2)},{part_id:"CRATE",unit:"ea",qty_required:"1"}],
}));
const meter = {id:"METER",sku:"METER",name:"Meter",base_unit:"ea",default_sell_price:"25",standard_unit_cost_6dp:"10"};
const fill = (name:string, value:string) => fireEvent.change(screen.getByLabelText(name), {target:{value}});
type Quote = {id:string; qty_options:QuoteQtyBreakOption[]; lines:QuoteLineRecord[]; status:string};

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

async function prepare() {
  vi.spyOn(globalThis, "fetch").mockResolvedValue(jsonResp({ok:true,data:{items:[],parts:[]}}));
  const save = vi.spyOn(bomcadApi,"createSalesQuote").mockResolvedValue({quote:{id:"Q1"}});
  renderLive(tenant, "enterprise_mfg", <SalesQuoteEditor tenant={tenant} company={company} source="change"
    live canAddItems={false} study={batches[0]} batches={batches} customers={[customer]} items={[meter]}
    onCancel={vi.fn()} onSaved={vi.fn()} onConfigure={vi.fn()}/>);
  fireEvent.change(await screen.findByTestId("std-quote-customer-select"), {target:{value:customer.id}});
  return async () => {
    fireEvent.click(screen.getByTestId("save-standard-quote-btn"));
    await waitFor(() => expect(save).toHaveBeenCalledOnce());
    return {...save.mock.calls[0][1], id:"Q1", status:"sent"} as Quote;
  };
}

it("offers independent prices, checks each quantity and keeps fixed costs inside each estimate", async () => {
  const save = await prepare();
  expect(screen.getByText("$138.72")).toBeVisible();
  expect(screen.getByText("$160.00")).toBeVisible();
  expect(screen.getByText("$240.00")).toBeVisible();
  expect(screen.queryByText("$538.72")).toBeNull();
  fill("Unit price for 20", "8.555");
  expect(screen.getByTestId("save-standard-quote-btn")).toBeDisabled();
  fill("Unit price for 20", "8.50");
  fireEvent.click(screen.getByRole("checkbox", {name:"12 ea"}));
  expect(screen.getByRole("checkbox", {name:"20 ea"})).toBeDisabled();
  const quote = await save();
  expect(quote.lines).toEqual([]);
  expect(quote.qty_options).toMatchObject([
    {qty:"20", total_price:"170.00", setup_fee:"0.00", batch:{unit_price:"8.50",configuration_json:{estimated_unit_cost:"6.000000"}}},
    {qty:"50", total_price:"240.00", setup_fee:"0.00", batch:{configuration_json:{estimated_unit_cost:"3.600000"}}},
  ]);
});

it("prints one offer, requires an explicit choice and rejects switched terms before trial production", async () => {
  const raw = await (await prepare())();
  const client = new QueryClient();
  const key = ["sales-quotes",tenant,company];
  client.setQueryData(key,{quotes:[raw]});
  const choose = (quantity?:string) => recordSampleQuote(client,tenant,company,"Q1","approved",undefined,"PO1",quantity);
  expect(() => choose()).toThrow(/quantity/);
  expect(() => choose("21")).toThrow(/quantity/);
  choose("20");
  expect(() => choose("12")).toThrow(/quantity/);
  const saved = client.getQueryData<{quotes:Quote[]}>(key)!.quotes[0];
  expect(saved.lines).toMatchObject([{qty:"20",unit_price:"8.00",
    configured_bom_json:{lines:[{part_id:"CLIP",qty_required:"40"},{part_id:"CRATE",qty_required:"1"}]}}]);
  const accepted: UnifiedQuoteRow = {
    ...saved, source:"sales_quote", customerId:"C1", customerName:"Northstar", title:"Meters", date:"2026-12-01",
    mode:"mutually_exclusive_qty_breaks", totalDisplay:"$160.00", qtyOptions:saved.qty_options.map(o => ({
      qty:o.qty, unitPrice:o.unit_price, setupFee:o.setup_fee ?? "0", totalPrice:o.total_price, selected:o.selected, batch:o.batch,
    })),
  };
  const order: SalesOrderRecord = {
    id:"SO1", company, plant_id:"A1", order_date:accepted.date, customer_id:"C1", currency:"USD", lines:[],
  };
  const history = comparisons(order, {orders:[], quotes:[accepted], onOrder:vi.fn(), onQuote:vi.fn()});
  expect(history.quotes.map(r => [r.tier?.qty, r.status])).toEqual([
    ["20", "Accepted"], ["12", "Not chosen"], ["50", "Not chosen"],
  ]);
  const bids = history.quotes.map(row => bidBatch(accepted, row.tier));
  expect(bids[0]).toMatchObject({count:20, sale:160, cost:120, estimate:40, item:"METER · Rev B"});
  expect(bids[2]).toMatchObject({count:50, sale:240, cost:180, estimate:60, item:"METER · Rev B"});
  expect(bids[2].result).toBeUndefined();
  const copy = sampleQuoteDocument(accepted,"Main Street");
  const html = await new Promise<string>(resolve => {
    const reader = new FileReader();
    reader.onload = () => resolve(String(reader.result));
    reader.readAsText(copy.blob);
  });
  expect(html).toContain("Accepted 20 ea");
  expect(html).toContain("$240.00");
  expect(html).not.toMatch(/Internal only|CLIP|CRATE|60\.00<\/td><td>|538\.72|batch_cost|targetMargin/);
  const release = () => sampleQuoteOrder(client,tenant,company,accepted,"A1","PO1",{},"2027-01-01");
  accepted.lines[0].unit_price = "5";
  expect(release).toThrow(/exact quantity/);
  accepted.lines[0].unit_price = "8.00";
  accepted.lines[0].qty = "12";
  expect(release).toThrow(/exact quantity/);
  client.clear();
});
