import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { QueryClient } from "@tanstack/react-query";
import { todayIsoDate } from "../../../lib/format";
import { normalizeOrderUnit, type UnifiedQuoteRow } from "../SalesQuoteModel";
import { quoteDraft } from "../SalesQuoteDocument";
import { recordSampleQuote } from "../SalesSampleOrders";
import { buyerDocument, buyerMessage } from "./document";
import { newSampleKey, offerTerms, proposedEntries, readReply, sampleRevision } from "./offer";
import { ReviewReply } from "./ReviewReply";

afterEach(cleanup);

const quote: UnifiedQuoteRow = {
  id: "QT-123", source:"sales_quote", offerKey:newSampleKey(), status:"sent", customerName:"High Plains Supply",
  customerId:"C1", title:"Seasonal telemetry", date:todayIsoDate(), validUntil:todayIsoDate(30), paymentDays:0,
  mode:"mutually_exclusive_qty_breaks", totalDisplay:"3 quantities", lines:[],
  customerRequest:"PRIVATE-NOTE", buyerNote:"PRIVATE-BUYER",
  qtyOptions: [12,20,50].map((count,i) => {
    const amount = [2400,3200,7150][i], rate = (amount/count).toFixed(2);
    return {
      qty:String(count), unitPrice:rate, totalPrice:amount.toFixed(2), setupFee:"0",
      batch:{
        description:"Monitor", qty:String(count), unit:"ea", unit_price:rate, line_total:amount.toFixed(2), line_no:10,
        configuration_json:{
          study:{ company:"US01",partId:"MON",toRevision:"B",components:[{part_id:"PRIVATE-CORE"}],quantity:count,
            materialCost:2157.13, evidence:{reason:"PRIVATE-REASON"} },
          requested_ship_date:todayIsoDate(11), estimated_unit_cost:"119.85", additional_batch_cost:"218.05",
        },
      },
    };
  }),
};

const terms = offerTerms(quote);
const header = [terms.heading,"Accept · " + terms.choices[1].confirmation,"Buyer · Claire Ortiz"];
const accept = [...header,"PO · HPR-834"].join("\n");
const change = [...header,"Quantity · 18","Unit price · 155.00","Ship date · " + todayIsoDate(16),"Request · Keep the crate."].join("\n").replace("Accept ·","Request changes ·");

it("offers three exact choices without costs, engineering evidence, previous correspondence or remote dependencies", async () => {
  const offer = {...quote, notes:'<script>close()</script> & "quotes"', title:'Test </title><img src=x onerror="close()">'};
  const {html} = buyerDocument(offer,"Sunpulse",false);
  const page = new DOMParser().parseFromString(html,"text/html");
  expect(page.querySelectorAll("img,link,iframe,script[src],form[action],a[href]")).toHaveLength(0);
  expect(page.querySelectorAll("script")).toHaveLength(1);
  expect(page.querySelectorAll("input[name=choice]")).toHaveLength(3);
  expect(page.querySelector("[name=choice]:checked")).toBeNull();
  expect(page.body.textContent).toContain("Due on receipt");
  expect(page.body.textContent).toContain("MON · Rev B");
  expect(page.body.textContent).toContain(offer.notes);
  expect(html).not.toMatch(/119\.85|218\.05|2157\.13|PRIVATE|12,750|materialCost|customerId/);
  const text = buyerMessage(offer,"Sunpulse",false);
  expect(text).toContain("Accept " + terms.choices[1].selection);
  expect(text).not.toMatch(/PRIVATE|119\.85/);
  const pdf = {arrayBuffer:async () => new Uint8Array([37,80,68,70]).buffer} as Blob;
  const draft = await quoteDraft(offer,"buyer@example.test","Sunpulse",pdf);
  const mail = await new Promise<string>(resolve => {
    const reader = new FileReader();
    reader.onload = () => resolve(String(reader.result));
    reader.readAsText(draft);
  });
  expect(mail).toContain('filename="QT-123.pdf"');
  expect(mail).toContain('filename="Quote-QT-123.html"');
});

it("matches a reply to one unchanged offer and leaves later revisions and other buyers alone", () => {
  expect(readReply(accept.replaceAll("\n","\r\n"),[quote])).toMatchObject({name:"Claire Ortiz",po:"HPR-834",choice:"20",decision:"accept"});
  for (const text of [
    accept.replace("20 ea","50 ea"), accept.replace("160.00","159.00"), accept.replace("3200","3201"),
    accept.replace(todayIsoDate(11),todayIsoDate(10)), accept.replace("Ortiz","Ortiz\nBuyer · Tina"),
    accept.replace("Claire Ortiz","Your name"), accept.replace("HPR-834","HPR-834\nRequest · Discount"),
    accept + "\nYes if you change the price", change + "\nPO · HPR", change.replace("18\n","-5\n"),
    change.replace(todayIsoDate(16),"2026-02-31"), change.replace("155.00","infinity"),
  ]) expect(() => readReply(text,[quote])).toThrow();
  for (const status of ["draft","approved","converted","superseded","expired","declined"]) {
    expect(() => readReply(accept,[{...quote,status}])).toThrow();
  }
  expect(() => readReply(accept,[{...quote,offerKey:newSampleKey()}])).toThrow(/changed/);
  expect(() => readReply(accept,[{...quote,validUntil:todayIsoDate(-1)}])).toThrow(/expired/);
  expect(() => readReply(accept,[{...quote,id:"QT-123-R2"}])).toThrow();
});

it("gives the seller a reviewable proposal and supersedes the sent trial offer once", () => {
  const reply = readReply(change,[quote]);
  expect(proposedEntries(reply)).toMatchObject([{unit:"ea",description:"Monitor",quantity:"18",price:"155.00"}]);
  const saved = {id:quote.id, status:"sent", customer_id:"C1", offer_key:quote.offerKey};
  const draft = { customer_id:"C1", status:"draft", offer_key:newSampleKey() };
  const revised = sampleRevision([saved],reply,draft);
  expect(revised.quotes).toMatchObject([
    {id:"QT-123-R2",status:"draft",previous_quote_id:"QT-123"},
    {id:"QT-123",lifecycle_status:"superseded",superseded_by_quote_id:"QT-123-R2"},
  ]);
  expect(saved.status).toBe("sent");
  expect(() => sampleRevision(revised.quotes, reply, draft)).toThrow();
  expect(() => sampleRevision([saved], reply, {...draft,customer_id:"C2"})).toThrow();
  const client = new QueryClient();
  client.setQueryData(["sales-quotes","factory","US01"], {quotes:revised.quotes});
  expect(() => recordSampleQuote(client,"factory","US01",quote.id,"approved",undefined,"PO","20",quote.offerKey)).toThrow();
});

it("requires sender confirmation and keeps an inquiry separate from the acceptance action", async () => {
  const onAccept = vi.fn(), onChange = vi.fn();
  render(<ReviewReply input={{content:change}} quotes={[quote]} onClose={vi.fn()} onAccept={onAccept} onChange={onChange}/>);
  const next = await screen.findByRole("button",{name:"Prepare revision"});
  expect(next).toBeDisabled();
  expect(screen.getByText("$2,790.00")).toBeVisible();
  expect(screen.queryByText("Record acceptance")).toBeNull();
  fireEvent.click(screen.getByRole("checkbox"));
  fireEvent.click(next);
  expect(onChange).toHaveBeenCalledOnce();
  expect(onAccept).not.toHaveBeenCalled();
});

it("confirms only the accepted quantity and PO and keeps private correspondence out", () => {
  const chosen = {...quote, status:"converted", customerPo:"HPR-834", convertedSoId:"SO-491",
    qtyOptions:quote.qtyOptions.map(option => ({...option, selected:option.qty === "20"}))};
  const {html} = buyerDocument(chosen, "Sunpulse", false);
  expect(html).toContain("Order confirmation");
  expect(html).toContain("SO-491");
  expect(html).toContain("HPR-834");
  expect(html).toContain("20 ea");
  expect(html).toContain("$3,200.00");
  expect(html).not.toMatch(/12 ea|50 ea|PRIVATE|<script>|<form/);
});

it("accepts one signed line by message and maps a precise counteroffer to the selected price", () => {
  const text = buyerMessage(quote,"Sunpulse",false);
  const lines = text.split("\n").filter(l => l.startsWith("Accept "));
  expect(lines).toHaveLength(3);
  expect(text).toContain("20 ea at $160.00 = $3,200.00");
  expect(text).toContain("MON · Rev B");
  expect(text).not.toMatch(/PRIVATE|119\.85|2157\.13/);
  const signed = lines[1].replace("Your name","Sol Flores");
  const requested = signed.replace("Accept","Change");
  const dated = requested + " / 18 at $155 by " + todayIsoDate(16);
  expect(readReply(dated,[quote])).toMatchObject({
    decision:"change",choice:"20",text:dated,name:"Sol Flores",qty:"18",price:"155",ship:todayIsoDate(16),
  });
  expect(readReply(requested + " / Can you ship Monday?",[quote])).toMatchObject({
    decision:"change",choice:"20",name:"Sol Flores",message:"Can you ship Monday?",
  });
  expect(readReply(signed + " / PO HPR-834",[quote])).toMatchObject({decision:"accept",choice:"20",po:"HPR-834"});
  expect(readReply(signed,[quote]).po).toBeUndefined();
  for (const line of [lines[1], requested, signed.replace("20 ea","12 ea"), signed.replace("160.00","150.00"),
    signed.replace("3,200","3,200.1"), signed+" / if you ship Monday", signed+" / PO 101 / if you ship Monday",
    signed+"\nonly on Monday", dated.replace(todayIsoDate(16),"2026-02-31")]) {
    expect(() => readReply(line,[quote])).toThrow();
  }
  for (const stale of [{nextQuote:"Q2"}, {status:"expired"}, {offerKey:newSampleKey()}]) {
    expect(() => readReply(signed,[{...quote,...stale}])).toThrow();
  }
  expect(() => readReply(signed,[quote,{...quote,id:"Q2"}])).toThrow(/more than one quote/);
});

it("carries measured quantities into the offer and change request in the sold unit", () => {
  const yard=normalizeOrderUnit("yards");
  expect(yard).toBe("yd");
  const fabric: UnifiedQuoteRow = {...quote,mode:"standard_lines",qtyOptions:[],lines:[
    {line_no:1, description:"Cotton linen",unit:yard,qty:"2.25",unit_price:"14.00"},
  ]};
  const {heading,choices}=offerTerms(fabric);
  expect(choices[0].confirmation).toContain("2.25 yd at USD 14.00 · USD 31.50");
  const reply=readReply([heading,"Request changes · " + choices[0].confirmation,"Buyer · Jo","Quantity · 3.75"].join("\n"),[fabric]);
  expect(proposedEntries(reply)).toMatchObject([{quantity:"3.75",unit:"yd"}]);
});
