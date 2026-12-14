import { describe, expect, it } from "vitest";
import { formatMoney, formatSignedMoney, normalizeZero } from "../lib/format";
import {
  formatAccountRole,
  formatFuelKind,
  formatMacrsClass,
  formatPdmState,
  formatStatusLabel,
} from "../lib/enumLabels";

const areaSources = import.meta.glob("../areas/**/*.tsx", {
  query: "?raw",
  import: "default",
  eager: true,
}) as Record<string, string>;

const areaEntries = Object.entries(areaSources).filter(([file]) => !file.endsWith(".test.tsx"));

describe("Bomcad Visual & Structural Craft Floor Guards", () => {
  it("enforces zero view-subtitle boilerplate paragraphs across all area views", () => {
    const offenders: string[] = [];
    for (const [file, src] of areaEntries) {
      if (/className\s*=\s*["'][^"']*\bview-subtitle\b/.test(src)) {
        offenders.push(file);
      }
    }
    expect(offenders).toEqual([]);
  });

  it("bans prompt-echo copy and redundant Studio Stage branding across all views", () => {
    const banned: Array<{ label: string; regex: RegExp }> = [
      { label: "Studio Stage", regex: /Parts\s*&\s*3D\s+Studio\s+Stage/i },
      { label: "Prompt-echo Fit copy", regex: /Failures listed first in plain sentences/i },
      { label: "Double plus Add Component", regex: /\+\s+\+\s*Add Component/i },
      { label: "Hardcoded CM25 fake formula", regex: /35\s*\+\s*bars\.length\s*\*\s*18/ },
      { label: "Dead popup noopener print", regex: /window\.open\([^)]*noopener/ },
    ];
    const hits: string[] = [];
    for (const [file, src] of areaEntries) {
      for (const rule of banned) {
        if (rule.regex.test(src)) {
          hits.push(`${rule.label} in ${file}`);
        }
      }
    }
    expect(hits).toEqual([]);
  });

  it("prevents fabricated Austin/Wichita addresses in Quote PDFs", () => {
    const salesSrc = areaSources["../areas/operations/SalesCpqView.tsx"] ?? "";
    expect(salesSrc.length).toBeGreaterThan(0);
    expect(salesSrc).not.toMatch(/Austin,\s*TX\s*78701/i);
    expect(salesSrc).not.toMatch(/Wichita,\s*KS\s*67202/i);
  });

  it("prevents unformatted raw enum JSX expressions (.fuel_kind, .macrsClass, .pdm_state)", () => {
    const offenders: string[] = [];
    const rawEnumJsx = /\{[a-zA-Z0-9_?.]+\.(fuel_kind|macrsClass|pdm_state)\}/g;
    for (const [file, src] of areaEntries) {
      const matches = src.match(rawEnumJsx);
      if (matches && matches.length > 0) {
        offenders.push(`${file}: ${matches.join(", ")}`);
      }
    }
    expect(offenders).toEqual([]);
  });

  it("never formats negative zero (-$0.00)", () => {
    expect(normalizeZero(-0.0001)).toBe(0);
    expect(formatMoney(-0)).toBe("$0.00");
    expect(formatMoney(-0.0004)).toBe("$0.00");
    expect(formatSignedMoney(-0)).toBe("$0.00");
    expect(formatSignedMoney(-0.0004)).toBe("$0.00");
    expect(formatSignedMoney(-42.5)).toBe("−$42.50");
    expect(formatSignedMoney(42.5)).toBe("+$42.50");
  });

  it("maps core internal enums to plain human-readable labels", () => {
    expect(formatFuelKind("off_road_diesel")).toBe("Off-road diesel");
    expect(formatMacrsClass("macrs_7yr")).toBe("7-yr MACRS");
    expect(formatPdmState("in_work")).toBe("In work");
    expect(formatPdmState("checked_out")).toBe("Checked out");
    expect(formatStatusLabel("expedite_requested")).toBe("Expedite requested");
    expect(formatAccountRole("operating_loc")).toBe("Operating line of credit");
  });
});
