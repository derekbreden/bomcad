import { QueryClient } from "@tanstack/react-query";
import { cleanup, fireEvent, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { bomcadApi } from "../../api/client";
import { jsonResp, renderLive } from "../../test/liveView";
import type { QuoteLineRecord, QuoteQtyBreakOption, SalesOrderRecord } from "../../types/domain";
import type { QuoteStudy } from "../engineering/quoteStudy";
import { buyerDocument } from "./buyer/document";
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

async function prepare(proposals = batches) {
  vi.spyOn(globalThis, "fetch").mockResolvedValue(jsonResp({ok:true,data:{items:[],parts:[]}}));
  const save = vi.spyOn(bomcadApi,"createSalesQuote").mockResolvedValue({quote:{id:"Q1"}});
  renderLive(tenant, "enterprise_mfg", <SalesQuoteEditor tenant={tenant} company={company} source="change"
    live canAddItems={false} study={proposals[0]} batches={proposals} customers={[customer]} items={[meter]}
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

it("rescales machine time for every quantity while retaining the seller’s manual prices", async () => {
  const machineTime = { setupMinutes:"30", cycleMinutes:"2.5", hourlyRate:"96.00", fixedCost:"12.00" };
  const save = await prepare(batches.map(b => ({...b, machineTime})));
  expect(screen.getByLabelText("Setup min")).toHaveValue("30");
  expect(screen.getByLabelText("Other fixed costs")).toHaveValue("12.00");
  expect(screen.getByLabelText("Unit price for 12")).toHaveValue("16.89");
  expect(screen.getByLabelText("Unit price for 50")).toHaveValue("10.14");
  fill("Unit price for 20", "19.00");
  fill("Rate $/hr", "0");
  expect(screen.getByTestId("save-standard-quote-btn")).toBeDisabled();
  fill("Rate $/hr", "120");
  expect(screen.getByLabelText("Unit price for 12")).toHaveValue("19.56");
  expect(screen.getByLabelText("Unit price for 20")).toHaveValue("19.00");
  expect(screen.getByLabelText("Unit price for 50")).toHaveValue("11.79");
  const quote = await save();
  expect(quote.qty_options.map(o => o.batch?.configuration_json?.additional_batch_cost)).toEqual(["132.00","172.00","322.00"]);
  for (const option of quote.qty_options) {
    expect(option.batch?.configuration_json?.machine_time).toEqual({...machineTime, hourlyRate:"120.00"});
    expect(option.batch?.configuration_json?.study).not.toHaveProperty("machineTime");
  }
});

it("uses the quoted setup and cycle rate for a buyer’s new quantity without exposing them in the buyer copy", async () => {
  const data = {
    items: [{...meter, company}, {company, id:"CLIP", base_unit:"ea", standard_unit_cost_6dp:"1.00"},
      {company, id:"CRATE", base_unit:"ea", standard_unit_cost_6dp:"20.00"}],
    boms: [{company, id:"BOM1", parent_item_id:"METER", plant_id:"A1", revision:"A", base_qty:"1", lines:[
      {component_item_id:"CLIP",qty_per:"1",unit:"ea"}, {component_item_id:"CRATE",qty_per:"1",unit:"ea",fixed_qty:true},
    ]}],
  };
  vi.spyOn(globalThis, "fetch").mockImplementation(async path => {
    const result = String(path).includes("master/boms") ? data.boms : data.items;
    return jsonResp({ok:true,data:{items:result.map(row => ({data:row})),parts:[]}});
  });
  const revise = vi.spyOn(bomcadApi, "reviseQuote").mockResolvedValue({quote:{id:"Q1-R2"}});
  const machine_time = {setupMinutes:"24",cycleMinutes:"2",hourlyRate:"60.00",fixedCost:"8.00"};
  const study: QuoteStudy = {
    ...batches[0], components:[batches[0].components[0],{...batches[0].components[1],qty_fixed:"1"}],
    evidence:{effectiveDate:"2026-12-01",currentPart:"CLIP",proposedPart:"CLIP",currentQty:"1",proposedQty:"2",unit:"ea",
      reason:"Private", measurement:"", basis:"per assembly", shortages:"", orderImpact:"", workOrders:[], salesOrders:[]},
  };
  const quote: UnifiedQuoteRow = {id:"Q1",status:"sent",mode:"mutually_exclusive_qty_breaks",source:"sales_quote",
    customerId:"C1",customerName:"Northstar",title:"Meter",date:"2026-12-01",totalDisplay:"$138.72",offerKey:"A".repeat(24),
    lines:[],qtyOptions:[{qty:"12",unitPrice:"11.56",setupFee:"0",totalPrice:"138.72",batch:{
      line_no:10,qty:"12",item_id:"METER",unit:"ea",unit_price:"11.56",line_total:"138.72",taxable:true,
      description:"Meter",is_configured_mto:true,configuration_json:{study,additional_batch_cost:"56.00",machine_time},
    }}],
  };
  expect(buyerDocument(quote, "Job shop", false).html).not.toMatch(/machine_time|cycleMinutes|hourlyRate|60\.00|Private/);
  renderLive(tenant, "enterprise_mfg", <SalesQuoteEditor tenant={tenant} company={company} source="change"
    live canAddItems={false} reply={{quote, decision:"change", qty:"8", choice:"12", name:"Pat", text:"Reprice eight"}}
    customers={[customer]} items={[meter]} onCancel={vi.fn()} onSaved={vi.fn()} onConfigure={vi.fn()}/>);
  expect(await screen.findByLabelText("Min per unit")).toHaveValue("2");
  expect(screen.getByLabelText("Other fixed costs")).toHaveValue("8.00");
  expect(screen.getByText(/40 min for 8/)).toHaveTextContent("$40.00");
  fireEvent.click(screen.getByRole("button", { name:/Use .14.00 each for 25%/ }));
  fireEvent.click(screen.getByTestId("save-standard-quote-btn"));
  await waitFor(() => expect(revise).toHaveBeenCalledOnce());
  expect(revise.mock.calls[0][2]?.proposed_lines).toMatchObject([{qty:"8",unit_price:"14.00",configuration_json:{
    machine_time,additional_batch_cost:"48.00",estimated_unit_cost:"10.500000",study:{quantity:8,materialCost:36},
  }}]);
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
