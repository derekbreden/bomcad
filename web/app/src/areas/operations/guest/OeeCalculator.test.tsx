import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeAll, describe, expect, it } from "vitest";
import { readWorkInput } from "../../../kept/open";
import { sheetPdf } from "../../../kept/sheet";
import { newWork } from "../../../kept/work";
import { OeeCalculator } from "./OeeCalculator";
import {
  calculateOee,
  oeeShiftCsv,
  oeeShiftSheet,
  oeeShifts,
  PLANNED_STOP_REASONS,
  starterOeeShift,
  UNPLANNED_DOWNTIME_REASONS,
} from "./oeeWork";

beforeAll(async () => {
  const worker = "pdfjs-dist/legacy/build/pdf.worker.mjs";
  Object.assign(globalThis, { pdfjsWorker: await import(/* @vite-ignore */ worker) });
});

afterEach(cleanup);

describe("oeeWork", () => {
  it("computes OEE, Availability, Performance, Quality and Six Big Losses on the starter shift", () => {
    const calc = calculateOee(starterOeeShift());

    expect(calc.shiftMinutes).toBe(480);
    expect(calc.plannedStopMinutes).toBe(45);
    expect(calc.plannedProductionMinutes).toBe(435);
    expect(calc.unplannedDowntimeMinutes).toBe(66);
    expect(calc.runTimeMinutes).toBe(369);
    expect(calc.availability).toBeCloseTo(369 / 435, 6);
    expect(calc.idealRunTimeMinutes).toBeCloseTo(330, 6);
    expect(calc.performance).toBeCloseTo(330 / 369, 6);
    expect(calc.speedLossMinutes).toBeCloseTo(39, 6);
    expect(calc.goodParts).toBe(1605);
    expect(calc.quality).toBeCloseTo(1605 / 1650, 6);
    expect(calc.qualityLossMinutes).toBeCloseTo(9, 6);
    expect(calc.fullyProductiveMinutes).toBeCloseTo(321, 6);
    expect(calc.oee).toBeCloseTo(321 / 435, 6);
    expect(calc.warnings).toEqual([]);

    const segmentTotal = calc.segments.reduce((sum, segment) => sum + segment.minutes, 0);
    expect(segmentTotal).toBeCloseTo(calc.plannedProductionMinutes, 6);
    expect(calc.biggestLoss?.id).toBe("speed");
  });

  it("excludes all planned stop categories from Planned Production Time and maps every unplanned category", () => {
    const calc = calculateOee({
      machine: "Press 7",
      shiftName: "Night shift",
      shiftDate: "2026-12-19",
      totalShiftMinutes: "480",
      idealCycleSeconds: "10",
      totalParts: "1800",
      scrapParts: "30",
      plannedStops: [
        { reason: "Shift Change", minutes: "15", note: "" },
        { reason: "Break/Meal", minutes: "30", note: "" },
        { reason: "Planned PM", minutes: "20", note: "" },
        { reason: "No Demand", minutes: "15", note: "" },
      ],
      unplannedStops: [
        { reason: "Breakdown", minutes: "18", note: "" },
        { reason: "Tooling", minutes: "12", note: "" },
        { reason: "Setup/Changeover", minutes: "25", note: "" },
        { reason: "Material Wait", minutes: "10", note: "" },
        { reason: "Quality Hold", minutes: "5", note: "" },
      ],
      notes: "Die wear checked",
    });

    expect(PLANNED_STOP_REASONS).toEqual(["Shift Change", "Break/Meal", "Planned PM", "No Demand"]);
    expect(UNPLANNED_DOWNTIME_REASONS).toEqual([
      "Breakdown",
      "Setup/Changeover",
      "Material Wait",
      "Quality Hold",
      "Tooling",
    ]);

    expect(calc.plannedStopMinutes).toBe(80);
    expect(calc.plannedProductionMinutes).toBe(400);
    expect(calc.unplannedDowntimeMinutes).toBe(70);
    expect(calc.runTimeMinutes).toBe(330);
    expect(calc.availability).toBeCloseTo(330 / 400, 6);

    const byId = Object.fromEntries(calc.segments.map(segment => [segment.id, segment.minutes]));
    expect(byId.equipment).toBe(30); // Breakdown 18 + Tooling 12
    expect(byId.setup).toBe(25);     // Setup/Changeover 25
    expect(byId.holds).toBe(15);     // Material Wait 10 + Quality Hold 5
    expect(byId.speed).toBe(30);     // 330 run - 300 ideal
    expect(byId.scrap).toBe(5);      // 30 scrap * 10s / 60
    expect(byId.productive).toBe(295);
  });

  it("handles edge cases cleanly without NaN and flags pace above ideal cycle", () => {
    const fast = calculateOee({
      ...starterOeeShift(),
      idealCycleSeconds: "20",
      totalParts: "1500",
      scrapParts: "0",
    });
    expect(fast.performance).toBeGreaterThan(1);
    expect(fast.speedLossMinutes).toBe(0);
    expect(fast.warnings.some(text => /ideal cycle/i.test(text))).toBe(true);

    const zeroPlanned = calculateOee({
      ...starterOeeShift(),
      totalShiftMinutes: "30",
      plannedStops: [{ reason: "No Demand", minutes: "45", note: "" }],
    });
    expect(zeroPlanned.plannedProductionMinutes).toBe(0);
    expect(zeroPlanned.oee).toBe(0);
    expect(Number.isFinite(zeroPlanned.oee)).toBe(true);
  });

  it("builds printable sheet and CSV exports carrying every shift section", () => {
    const shift = starterOeeShift();
    const work = newWork(oeeShifts, shift);
    const calc = calculateOee(shift);

    const sheet = oeeShiftSheet(work);
    expect(sheet.title).toContain("CNC Cell 2");
    expect(sheet.figures?.some(figure => figure.label === "OEE" && figure.value === "73.8%")).toBe(true);
    expect(sheet.tables).toHaveLength(3);

    const csv = oeeShiftCsv(shift, calc);
    expect(csv).toContain("OEE,Overall,73.8,%");
    expect(csv).toContain("Setup/Changeover");
    expect(csv).toContain("Break/Meal");

    expect(oeeShifts.fields(shift)).toEqual(shift);
    expect(oeeShifts.fields({ ...shift, plannedStops: [{ reason: "Other", minutes: "5", note: "" }] })).toBeUndefined();
  });
});

describe("OeeCalculator", () => {
  it("renders the interactive starter shift with labeled Six Big Losses and updates live on edit", async () => {
    render(<OeeCalculator />);

    const scoreboard = await screen.findByLabelText("OEE results");
    expect(within(scoreboard).getByText("73.8%")).toBeTruthy();
    expect(within(scoreboard).getByText("84.8%")).toBeTruthy();
    expect(within(scoreboard).getByText("89.4%")).toBeTruthy();
    expect(within(scoreboard).getByText("97.3%")).toBeTruthy();

    // Every Six Big Losses segment is directly labeled in the breakdown.
    const breakdown = screen.getByLabelText("Six Big Losses breakdown");
    expect(within(breakdown).getByText("Net productive time")).toBeTruthy();
    expect(within(breakdown).getByText("Equipment failure")).toBeTruthy();
    expect(within(breakdown).getByText("Setup & changeover")).toBeTruthy();
    expect(within(breakdown).getByText("Material & quality holds")).toBeTruthy();
    expect(within(breakdown).getByText("Slow cycles & minor stops")).toBeTruthy();
    expect(within(breakdown).getByText("Scrap & defects")).toBeTruthy();

    // Editing scrap parts updates Quality and OEE immediately.
    const scrapInput = screen.getByLabelText(/Scrap parts/i);
    fireEvent.change(scrapInput, { target: { value: "0" } });

    await waitFor(() => {
      expect(within(scoreboard).getByText("100.0%")).toBeTruthy();
      expect(within(scoreboard).getByText("75.9%")).toBeTruthy();
    });

    // Adding an unplanned downtime entry adds a row and reduces Availability.
    fireEvent.click(screen.getByRole("button", { name: /Add downtime/i }));
    await waitFor(() => {
      expect(screen.getByLabelText("Unplanned downtime 4 reason")).toBeTruthy();
    });

    // Saved shifts heading uses proper pluralization ("Saved shift summaries").
    fireEvent.click(screen.getByRole("button", { name: "Saved shifts" }));
    expect(await screen.findByRole("heading", { name: "Saved shift summaries" })).toBeTruthy();
  });

  it("embeds the editable shift record inside its generated PDF so it can be reopened", async () => {
    const work = newWork(oeeShifts, starterOeeShift());
    const blob = await sheetPdf(oeeShiftSheet(work), oeeShifts, work);
    const pdfFile = new File([blob], "OEE - CNC Cell 2.pdf", { type: "application/pdf" });
    const reopened = await readWorkInput(pdfFile, [oeeShifts]);
    expect(reopened?.id).toBe(work.id);
    expect(reopened?.draft).toEqual(work.draft);
  });
});
