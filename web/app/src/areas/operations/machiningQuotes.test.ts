import { QueryClient } from "@tanstack/react-query";
import { beforeAll, describe, expect, it } from "vitest";
import type { IssueDetail, IssueProject } from "../../api/issuesClient";
import { loadBrowserRecords } from "../../data/browserRecords";
import { readWorkLink, workLink } from "../../kept/link";
import { readWorkInput } from "../../kept/open";
import { newWork, workFile } from "../../kept/work";
import type { QuoteStudy } from "../engineering/quoteStudy";
import presets from "../../../../../crates/issues/workflows.json";
import {
  machiningFields, machiningQuoteAddress, machiningQuotes, machiningQuotesKey, quoteInSample, restoreQuotes,
  type MachiningQuote, type MachiningQuoteFields, type SampleQuote,
} from "./machiningQuotes";
import { shopCopyPdf, shopCopyRows } from "./shopCopyPdf";

beforeAll(async () => {
  const worker = "pdfjs-dist/legacy/build/pdf.worker.mjs";
  Object.assign(globalThis, { pdfjsWorker: await import(/* @vite-ignore */ worker) });
});

const plate = {
  units: "mm", name: "Pump adapter", revision: "B", material: "6061-T6", width: 160, height: 100, thickness: 8, minWall: 5,
  holes: [[16, 16], [144, 16], [144, 84], [16, 84]].map(([x, y], index) => ({ id: "H" + (index + 1), x, y, diameter: 6.6 })),
};

function study(quantity: number): QuoteStudy {
  return {
    tenant: "sunpulse-telemetry", company: "SP01", bomId: "BOM-SP-WP-MOUNT", plant: "SP-US01", effectiveDate: "2026-12-17",
    components: [{ part_id: "SP-WP-BLANK", qty_required: String(quantity), unit: "ea" }], partId: "SP-WP-MOUNT",
    partName: "Pump adapter plate", unit: "ea", fromRevision: "A", toRevision: "B", quantity,
    change: "Machine SP-WP-BLANK · Pump adapter · Rev B", description: "Pump adapter plate · Rev B",
    currentMaterialCost: 10 * quantity, materialCost: 10 * quantity, targetMargin: 30, unitPrice: "",
    evidence: { basis: "per assembly", currentPart: "SP-WP-BLANK", proposedPart: "SP-WP-BLANK", currentQty: "1", proposedQty: "1",
      unit: "ea", reason: "Fit the four pump flange pins at 90°.", measurement: "", plate } as QuoteStudy["evidence"],
  };
}

function option(qty: number, price: string, total: string, machining: string) {
  return {
    option_id: "QTY-" + qty, label: qty + " ea", qty: String(qty), setup_fee: "0.00", unit_price: price, total_price: total, selected: false,
    batch: { line_no: 10, item_id: "SP-WP-MOUNT", description: "Pump adapter plate · Rev B", qty: String(qty), unit: "ea",
      unit_price: price, line_total: total, configuration_json: {
        machine_time: { setupMinutes: "24", cycleMinutes: "2", hourlyRate: "60.00", fixedCost: "0.00" },
        additional_batch_cost: machining, study: study(qty),
      } },
  };
}

const customer = { company: "SP01", id: "C-RANCH", code: "C-RANCH", name: "High Plains Ranch Supply", payment_terms_days: 30 };
const quote: SampleQuote = {
  company: "SP01", id: "QT-582905", customer_id: "C-RANCH", title: "Pump adapter plate · Rev B", quote_date: "2026-12-17",
  valid_until: "2027-01-16", lines: [], mode: "mutually_exclusive_qty_breaks", status: "draft",
  qty_options: [option(1, "51.43", "51.43", "26.00"), option(12, "20.00", "240.00", "48.00"), option(50, "17.83", "891.50", "124.00")],
};

function record(fields: Partial<MachiningQuoteFields> = {}): MachiningQuote {
  return newWork(machiningQuotes, { quote, customer, ...fields } as MachiningQuoteFields);
}

function shop() {
  const client = new QueryClient();
  loadBrowserRecords(client);
  return client;
}

describe("a machining quote", () => {
  it("comes back into the sample machine shop beside its own quotes", () => {
    const kept = record();
    expect(machiningFields(JSON.parse(workFile(kept)).draft)).toEqual(kept.draft);
    const later = shop();
    restoreQuotes(later, [kept.draft]);
    expect(later.getQueryData<{ quotes: SampleQuote[] }>(machiningQuotesKey)?.quotes.map(row => row.id)).toEqual(["QT-582905"]);
    expect(quoteInSample(later, "QT-582905")).toMatchObject({ quote, customer: { id: "C-RANCH", name: customer.name } });
    restoreQuotes(later, [kept.draft]);
    expect(later.getQueryData<{ quotes: SampleQuote[] }>(machiningQuotesKey)?.quotes).toHaveLength(1);
    expect(machiningQuoteAddress("QT-582905")).toBe("?studio=sales&sample=sunpulse-telemetry#operations/quotes/QT-582905");
  });

  it("opens nothing that isn't a quote priced from a drawing in the machine shop", () => {
    expect(machiningFields({ quote: { ...quote, company: "OTHER" }, customer })).toBeUndefined();
    expect(machiningFields({ quote: { ...quote, qty_options: [] }, customer })).toBeUndefined();
    expect(machiningFields({ quote, customer: { ...customer, id: "C-OTHER" } })).toBeUndefined();
    expect(machiningFields({ quote, customer, review: { project: {}, detail: {} } })).toBeUndefined();
  });

  it("keeps its engineering review", () => {
    const project = { key: "ENG", name: "Engineering changes", company: "SP01", workflow: presets.engineering_quality,
      next_issue_number: 2 } as unknown as IssueProject;
    const detail = { issue: { key: "ENG-1", project_key: "ENG", company: "SP01", status: "verification",
      custom_fields: { change_study: study(12) } }, links: [], comments: [], activity: [] } as unknown as IssueDetail;
    const fields = machiningFields({ quote, customer, review: { project, detail } });
    expect(fields?.review?.detail.issue.key).toBe("ENG-1");
  });

  it("travels in a link and a shop copy that open it again whole", async () => {
    const kept = record();
    const link = await workLink(machiningQuotes, kept);
    expect(await readWorkLink(link, [machiningQuotes])).toEqual(kept);
    expect(shopCopyRows(kept).map(row => [row.quantity, row.total, row.machining, row.materials, row.margin])).toEqual([
      ["1 ea", "$51.43", "$26.00 · 26 min", "$10.00", "30.0%"],
      ["12 ea", "$240.00", "$48.00 · 48 min", "$120.00", "30.0%"],
      ["50 ea", "$891.50", "$124.00 · 2 h 4 min", "$500.00", "30.0%"],
    ]);
    const { blob, filename } = await shopCopyPdf(kept, link);
    expect(filename).toBe("High Plains Ranch Supply - Pump adapter plate · Rev B - QT-582905 - Shop copy.pdf");
    const bytes = new Uint8Array(await new File([blob], filename).arrayBuffer());
    expect(await readWorkInput(new File([bytes], filename, { type: "application/pdf" }), [machiningQuotes])).toEqual(kept);
  }, 30_000);
});
