import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, beforeAll, expect, it, vi } from "vitest";
import type { IssueRecord } from "../../api/issuesClient";
import type { QuoteStudy } from "../engineering/quoteStudy";
import { mountPlate } from "../engineering/plate/drawing";
import { measureWith } from "../engineering/clearance";
import { recordModel } from "../engineering/layoutRecord";
import { reviewSnapshot } from "../issues/engineeringReview";
import { approvedLayout, type BenchOrder } from "./benchApproval";
import { BenchDrawing, projectedLayout } from "./BenchDrawing";

let build: BenchOrder;
let ticket: IssueRecord;
let original: ArrayBuffer;
let preview: ArrayBuffer;
const tenant = "sample";
const company = "SP01";
const signed = { by: "Morgan Hall", actorId: "lead", at: "2026-12-15T16:00:00Z", action: "Approve revision", note: "Internal note" };

beforeAll(async () => {
  const { readFileSync } = await vi.importActual<{ readFileSync: (path: string) => Uint8Array }>("node:fs");
  const read = (path: string) => new Uint8Array(readFileSync(path)).buffer;
  original = read("../../examples/ranch-monitor/cad/ranch-monitor.mesh");
  const model = await recordModel(original, await measureWith(read("src/areas/engineering/bomcad.wasm")), "FILE-1", true);
  const reading = await model.read(model.layout.move);
  preview = reading.preview;
  const study: QuoteStudy = {
    tenant, company, ticketId: "ENG-24", plant: "A1", effectiveDate: "2026-12-15",
    bomId: "MONITOR", partId: "SP-UNIT-01", partName: "Ranch Water Monitor", unit: "ea",
    fromRevision: "A", toRevision: "B", change: "Double the core", quantity: 20,
    currentMaterialCost: 1125, materialCost: 2055, unitPrice: "150.00", targetMargin: 30, description: "Customer wording",
    components: [{ part_id: "SP-CORE-01", qty_required: "40", unit: "ea" }, { part_id: "SP-CLAMP-01", qty_required: "20", unit: "ea" }],
    evidence: {
      effectiveDate: "2026-12-15", currentPart: "SP-CORE-01", proposedPart: "SP-CORE-01",
      currentQty: "1", proposedQty: "2", unit: "ea", basis: "per assembly", reason: "Internal purpose",
      measurement: "4 mm clear", layout: reading.record, shortages: "", orderImpact: "", workOrders: [], salesOrders: [],
    },
  };
  ticket = { key: "ENG-24", company, status: "closed", resolution: "approved", issue_type: "change_request",
    blocked_by: [], custom_fields: { change_study: reviewSnapshot(study), review_log: [signed] } } as unknown as IssueRecord;
  build = { jobId: "WO-918", study, order: { id: "SO-010", company, order_date: study.effectiveDate, currency: "USD",
    plant_id: "A1", customer_id: "Secret customer", status: "confirmed", customer_po: "HPR-834",
    lines: [{ line_no: 1, item_id: "MONITOR-B-1", configured_sku: "MONITOR-B-1", unit_price: "150.00",
      qty_ordered: "20", unit: "ea", description: study.description, configuration_json: { study } }] } };
});

afterEach(cleanup);

it("withholds a shop copy for a different tenant, company, revision, plant, batch, geometry or ticket", () => {
  expect(approvedLayout(tenant, company, build, ticket)?.key).toBe("ENG-24");
  expect(approvedLayout("other", company, build, ticket)).toBeUndefined();
  expect(approvedLayout(tenant, "OTHER", build, ticket)).toBeUndefined();
  for (const patch of [{company: "OTHER"}, {toRevision: "C"}, {plant: "A2"}, {quantity: 1}, {ticketId: "ENG-23"},
    { evidence: { ...build.study.evidence!, layout: { ...build.study.evidence!.layout!, resultDigest: "changed" } } },
    { evidence: { ...build.study.evidence!, repeatRequest: "next-order" } }]) {
    const changed = { ...build, study: { ...build.study, ...patch } };
    expect(approvedLayout(tenant, company, changed, ticket)).toBeUndefined();
  }
});

it("never uses a reopened, limited, rejected, blocked or unsigned review as a release", () => {
  expect(approvedLayout(tenant, company, build)).toBeUndefined();
  const patches: Partial<IssueRecord>[] = [
    { status: "verification" }, { resolution: "limited_approval" }, { resolution: "declined" }, { blocked_by: ["ENG-1"] },
    { custom_fields: { ...ticket.custom_fields, review_log: [] } },
    { custom_fields: { ...ticket.custom_fields, review_log: [signed, { ...signed, action: "Reopen" }] } },
  ];
  for (const patch of patches) expect(approvedLayout(tenant, company, build, { ...ticket, ...patch })).toBeUndefined();
});

it("derives dimensions from the released solids and keeps customer, pricing and private notes off the sheet", () => {
  const approval = approvedLayout(tenant, company, build, ticket)!;
  if (approval.kind !== "layout") throw Error("Missing the model layout");
  const drawing = projectedLayout(preview, approval.layout);
  expect(drawing).toMatchObject({ width: 156, height: 56, pitch: 80 });
  expect(drawing.faces.spacing).toBe(approval.layout.gap.clearance_mm);
  expect(drawing.faces.spacing).toBe(4);
  render(<BenchDrawing build={build} approval={approval} preview={preview} original={original} />);
  const sheet = screen.getByRole("article");
  for (const fact of ["Revision B", "ENG-24", "WO-918", "Morgan Hall", "80 mm centers", "4 mm clear",
    "122 × 96 × 56 mm", "122 × 156 × 56 mm", "40 ea", "20 ea"]) expect(sheet).toHaveTextContent(fact);
  for (const secret of ["Secret customer", "HPR-834", "150.00", "2055", "Internal note", "Internal purpose", "Customer wording"])
    expect(sheet).not.toHaveTextContent(secret);
});

it("releases the exact pin pattern and hole locations approved for the order", () => {
  const plate = mountPlate();
  const evidence = { ...build.study.evidence!, plate, measurement: "", layout: undefined, currentPart: "SP-CLAMP-01",
    proposedPart: "SP-CLAMP-01", proposedQty: "1" };
  const study = { ...build.study, evidence };
  const approval = { ...ticket, custom_fields: { ...ticket.custom_fields, change_study: reviewSnapshot(study) } };
  const check = (drawing: typeof plate) => approvedLayout(tenant, company, {
    ...build, study: { ...study, evidence: { ...evidence, plate: drawing } },
  }, approval);
  expect(check(plate)).toMatchObject({ kind: "plate", plate });
  expect(check({ ...plate, material: "Brass" })).toBeUndefined();
  expect(check({ ...plate, holes: plate.holes.map(h => ({ ...h, x: h.x + 0.01 })) })).toBeUndefined();
  expect(check({ ...plate, fixture: { ...plate.fixture!, minClearance: 0.11 } })).toBeUndefined();
});
