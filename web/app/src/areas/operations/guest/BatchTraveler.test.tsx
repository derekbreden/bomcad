import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeAll, describe, expect, it } from "vitest";
import { readWorkInput } from "../../../kept/open";
import { sheetPdf } from "../../../kept/sheet";
import { newWork } from "../../../kept/work";
import { BatchTraveler } from "./BatchTraveler";
import {
  batchTravelerCsv,
  batchTravelers,
  batchTravelerSheet,
  calculateBatchTraveler,
  lastBatchQty,
  starterBatchTraveler,
} from "./batchTravelerWork";

beforeAll(async () => {
  const worker = "pdfjs-dist/legacy/build/pdf.worker.mjs";
  Object.assign(globalThis, { pdfjsWorker: await import(/* @vite-ignore */ worker) });
});

afterEach(cleanup);

describe("batchTravelerWork", () => {
  it("computes exact non-overtake overlapped lead time, bottleneck, and quoted job cost", () => {
    const starter = starterBatchTraveler();
    const calc = calculateBatchTraveler(starter);

    // 25 pcs: OP10 = 20 + 25*4 = 120m; OP20 = 15 + 25*6 = 165m; OP30 = 25 + 25*3 = 100m.
    expect(calc.sequentialTotalMin).toBe(385);
    expect(calc.bottleneck?.seq).toBe(20);

    // OP10 -> OP20 (send-ahead 5): trigger = 20 + 5*4 = 40m; OP20 slower (165m), ends at 40 + 165 = 205m.
    expect(calc.operations[0].ovStartMin).toBe(0);
    expect(calc.operations[0].ovEndMin).toBe(120);
    expect(calc.operations[1].ovStartMin).toBe(40);
    expect(calc.operations[1].ovEndMin).toBe(205);

    // OP20 -> OP30 (send-ahead 5, last batch 5): trigger = 40 + 15 + 5*6 = 85m;
    // OP30 is faster than OP20 (total 100m, tail = 5*3 = 15m, head = 85m -> finishes head at 170m < OP20 end 205m),
    // so non-overtake tail bound forces tail to start at 205m -> ovEnd = 205 + 15 = 220m!
    expect(calc.operations[2].ovStartMin).toBe(85);
    expect(calc.operations[2].ovTailStartMin).toBe(205);
    expect(calc.operations[2].ovEndMin).toBe(220);
    expect(calc.operations[2].waitGapMin).toBe(35);
    expect(calc.overlappedTotalMin).toBe(220);
    expect(calc.timeSavedMin).toBe(165);

    // Non-overtake invariant check for uneven transfer batch (e.g. qty 25, batch 6 -> last batch 1).
    expect(lastBatchQty(25, 6)).toBe(1);
    expect(lastBatchQty(25, 5)).toBe(5);

    // Material: 25 * 14.50 = 362.50; OP10: 2h*95=190; OP20: 2.75h*85=233.75; OP30: (100/60)*75=125 -> total 911.25.
    expect(calc.materialTotal).toBeCloseTo(362.5, 2);
    expect(calc.processingTotal).toBeCloseTo(548.75, 2);
    expect(calc.quotedCostTotal).toBeCloseTo(911.25, 2);
  });

  it("reverts to sequential timing when send-ahead is 0 or equals full batch", () => {
    const starter = starterBatchTraveler();
    const sequential = calculateBatchTraveler({
      ...starter,
      operations: starter.operations.map(op => ({ ...op, sendAheadQty: "0" })),
    });
    expect(sequential.overlappedTotalMin).toBe(sequential.sequentialTotalMin);
    expect(sequential.timeSavedMin).toBe(0);
  });

  it("embeds the editable job traveler inside its QR PDF so it can be reopened and exported to CSV", async () => {
    const fields = starterBatchTraveler();
    const work = newWork(batchTravelers, fields);
    const calc = calculateBatchTraveler(fields);

    const csv = batchTravelerCsv(fields, calc);
    expect(csv).toContain("Laser Cut & Form");
    expect(csv).toContain("TIG Weld & Deburr");

    const blob = await sheetPdf(batchTravelerSheet(work), batchTravelers, work);
    const file = new File([blob], "Traveler.pdf", { type: "application/pdf" });
    const reopened = await readWorkInput(file, [batchTravelers]);
    expect(reopened?.id).toBe(work.id);
    expect(reopened?.draft).toEqual(fields);
  });
});

describe("BatchTraveler UI", () => {
  it("renders starter routing, labels both timelines, and updates live when sliding transfer batch", async () => {
    render(<BatchTraveler />);

    const summary = await screen.findByLabelText("Lead time and cost summary");
    expect(within(summary).getByText("3h 40m")).toBeTruthy();
    expect(within(summary).getByText("6h 25m")).toBeTruthy();
    expect(within(summary).getByText("OP20")).toBeTruthy();

    const slider = screen.getByLabelText("Transfer batch size");
    fireEvent.change(slider, { target: { value: "25" } });

    await waitFor(() => {
      expect(within(summary).getByText(/Saves 0 min/i)).toBeTruthy();
    });

    // Every Gantt row reserves a stable Bottleneck badge slot so shifting bottleneck causes zero layout jump.
    const overlapped = screen.getByLabelText("Overlapped schedule");
    const badges = overlapped.querySelectorAll<HTMLElement>(".trv-bn-tag");
    expect(badges).toHaveLength(3);
    expect([...badges].map(el => el.dataset.active)).toEqual(["false", "true", "false"]);

    // Make OP10 slower than OP20: active Bottleneck badge shifts without changing badge count.
    const op10Run = screen.getByLabelText("Operation 1 run minutes");
    fireEvent.change(op10Run, { target: { value: "10" } });
    await waitFor(() => {
      const updated = overlapped.querySelectorAll<HTMLElement>(".trv-bn-tag");
      expect(updated).toHaveLength(3);
      expect([...updated].map(el => el.dataset.active)).toEqual(["true", "false", "false"]);
    });

    // Focused text input edits do not synchronously rewrite window.location.hash mid-typing.
    window.history.replaceState(null, "", "/batch-traveler/");
    const titleInput = screen.getByLabelText("Job title");
    titleInput.focus();
    fireEvent.change(titleInput, { target: { value: "40 Actuator Housings" } });
    expect(window.location.hash).toBe("");
    fireEvent.blur(titleInput);
    titleInput.blur();
    await waitFor(() => {
      expect(window.location.hash).toMatch(/^#open=TRV-/);
    });
  });
});
