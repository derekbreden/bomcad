import { afterEach, describe, expect, it } from "vitest";
import {
  SHOW_ALL_WORKSPACES_STORAGE_KEY,
  getDestinationDisplayLabel,
  getProfileConfig,
  isHanaActiveFromCoverage,
  normalizeBusinessProfile,
  readShowAllWorkspacesPreference,
  writeShowAllWorkspacesPreference,
} from "./profiles";
import {
  LOCAL_JURISDICTION_PRESETS,
  US_STATES_BY_CODE,
  US_STATES_TAX_TABLE,
  getUsStateInfo,
} from "./states";
import type { BusinessProfile } from "../types/domain";

describe("Business Profile Matrix, T8 HANA Activation Guard & 50-State + DC Tax Table", () => {
  afterEach(() => {
    localStorage.clear();
  });

  it("normalizes all 6 canonical business profiles and legacy/friendly aliases", () => {
    const canonical: BusinessProfile[] = [
      "ag_farm",
      "local_service",
      "hardware_d2c",
      "cnc_job_shop",
      "enterprise_mfg",
      "smb_general",
    ];
    for (const p of canonical) {
      expect(normalizeBusinessProfile(p)).toBe(p);
      expect(normalizeBusinessProfile(`  ${p.toUpperCase()}  `)).toBe(p);
    }

    // Friendly aliases
    expect(normalizeBusinessProfile("general")).toBe("smb_general");
    expect(normalizeBusinessProfile("hardware_gizmo")).toBe("hardware_d2c");
    expect(normalizeBusinessProfile("enterprise_manufacturing")).toBe("enterprise_mfg");

    // Additional convenience aliases + safe fallback
    expect(normalizeBusinessProfile("farm")).toBe("ag_farm");
    expect(normalizeBusinessProfile("agriculture")).toBe("ag_farm");
    expect(normalizeBusinessProfile("service")).toBe("local_service");
    expect(normalizeBusinessProfile("field_service")).toBe("local_service");
    expect(normalizeBusinessProfile("hardware")).toBe("hardware_d2c");
    expect(normalizeBusinessProfile("d2c")).toBe("hardware_d2c");
    expect(normalizeBusinessProfile("cnc")).toBe("cnc_job_shop");
    expect(normalizeBusinessProfile("job_shop")).toBe("cnc_job_shop");
    expect(normalizeBusinessProfile("enterprise")).toBe("enterprise_mfg");

    expect(normalizeBusinessProfile(null)).toBe("smb_general");
    expect(normalizeBusinessProfile(undefined)).toBe("smb_general");
    expect(normalizeBusinessProfile("unknown_custom_profile")).toBe("smb_general");
  });

  it("configures all 6 profiles accurately in live mode including CPA ZIP profile params and Schedule F", () => {
    const ag = getProfileConfig("ag_farm", { isLive: true, hasHanaSandbox: false });
    expect(ag.profile).toBe("ag_farm");
    expect(ag.defaultArea).toBe("books");
    expect(ag.defaultRoute).toBe("books.overview");
    expect(ag.postCreateDestination).toBe("books.overview");
    expect(ag.cpaZipProfileParam).toBe("ag_farm");
    expect(ag.defaultCpaProfile).toBe("farm");
    expect(ag.copy.taxScheduleLabel).toContain("Schedule F");
    expect(ag.showFuelTaxCredit).toBe(true);
    expect(ag.books.moneyInTabs[0]).toBe("farm");
    expect(ag.books.importSources[0]).toBe("pcmars");
    expect(ag.books.scheduleF).toBe(true);
    expect(ag.showMasterCountBadge).toBe(false);
    expect(ag.showHanaTabs).toBe(false);
    expect(ag.hiddenByDefaultRoutes).toContain("eng.cnc");
    expect(ag.hiddenByDefaultRoutes).toContain("ops.planning");
    expect(ag.recommendedRoutes.every((r) => r.startsWith("books."))).toBe(true);
    expect(getDestinationDisplayLabel("books.assets-tax", "Assets & Tax", "ag_farm", true)).toBe(
      "Equipment, Loans & Tax",
    );
    expect(getDestinationDisplayLabel("books.assets-tax", "Assets & Tax", "ag_farm", false)).toBe(
      "Assets & Tax",
    );

    const svc = getProfileConfig("local_service", { isLive: true, hasHanaSandbox: false });
    expect(svc.profile).toBe("local_service");
    expect(svc.defaultArea).toBe("books");
    expect(svc.defaultRoute).toBe("books.overview");
    expect(svc.books.moneyInTabs[0]).toBe("batch");
    expect(svc.books.moneyInTabs).toContain("crm");
    expect(svc.showFuelTaxCredit).toBe(true);
    expect(svc.cpaZipProfileParam).toBe("local_service");
    expect(svc.defaultCpaProfile).toBe("service");
    expect(svc.showHanaTabs).toBe(false);

    const hw = getProfileConfig("hardware_gizmo", { isLive: true, hasHanaSandbox: false });
    expect(hw.profile).toBe("hardware_d2c");
    expect(hw.defaultArea).toBe("engineering");
    expect(hw.defaultRoute).toBe("eng.parts");
    expect(hw.cpaZipProfileParam).toBe("hardware_d2c");
    expect(hw.defaultCpaProfile).toBe("hardware");
    expect(hw.showAdditive3dPrintTab).toBe(true);
    expect(hw.showMasterCountBadge).toBe(true);
    expect(hw.showHanaTabs).toBe(false);
    expect(hw.recommendedRoutes).toEqual(
      expect.arrayContaining(["ops.planning", "ops.quality"]),
    );
    expect(hw.destinationLabelOverrides["eng.cnc"]).toBe("CNC & 3D Print");

    const cnc = getProfileConfig("cnc_job_shop", { isLive: true, hasHanaSandbox: false });
    expect(cnc.profile).toBe("cnc_job_shop");
    expect(cnc.defaultArea).toBe("operations");
    expect(cnc.defaultRoute).toBe("ops.overview");
    expect(cnc.cpaZipProfileParam).toBe("cnc_job_shop");
    expect(cnc.defaultCpaProfile).toBe("cnc");
    expect(cnc.showAdditive3dPrintTab).toBe(true);
    expect(cnc.showMasterCountBadge).toBe(true);
    expect(cnc.showHanaTabs).toBe(false);
    expect(cnc.recommendedRoutes).toEqual(
      expect.arrayContaining(["ops.quality", "ops.sales", "ops.mes", "ops.inventory", "eng.cnc"]),
    );

    const ent = getProfileConfig("enterprise_manufacturing", {
      isLive: true,
      hasHanaSandbox: false,
    });
    expect(ent.profile).toBe("enterprise_mfg");
    expect(ent.defaultArea).toBe("operations");
    expect(ent.defaultRoute).toBe("ops.overview");
    expect(ent.cpaZipProfileParam).toBe("enterprise_mfg");
    expect(ent.defaultCpaProfile).toBe("enterprise");
    expect(ent.hiddenByDefaultRoutes).toHaveLength(0);
    expect(ent.showHanaTabs).toBe(false);

    const smb = getProfileConfig("general", { isLive: true, hasHanaSandbox: false });
    expect(smb.profile).toBe("smb_general");
    expect(smb.defaultArea).toBe("books");
    expect(smb.defaultRoute).toBe("books.overview");
    expect(smb.cpaZipProfileParam).toBe("smb_general");
    expect(smb.defaultCpaProfile).toBe("general");
    expect(smb.showFuelTaxCredit).toBe(false);
    expect(smb.books.moneyInTabs).not.toContain("crm");
    expect(smb.showHanaTabs).toBe(false);
  });

  it("gates showHanaTabs strictly by live HANA sandbox or offline HANA tenant", () => {
    const nonEnterprise: BusinessProfile[] = [
      "ag_farm",
      "local_service",
      "hardware_d2c",
      "cnc_job_shop",
      "smb_general",
    ];
    for (const profile of nonEnterprise) {
      expect(
        getProfileConfig(profile, { isLive: true, hasHanaSandbox: false }).showHanaTabs,
      ).toBe(false);
      expect(
        getProfileConfig(profile, { isLive: true, hasHanaSandbox: true }).showHanaTabs,
      ).toBe(true);
      expect(
        getProfileConfig(profile, {
          isLive: false,
          hasHanaSandbox: false,
          isOfflineHanaTenant: false,
        }).showHanaTabs,
      ).toBe(false);
      expect(
        getProfileConfig(profile, {
          isLive: false,
          hasHanaSandbox: false,
          isOfflineHanaTenant: true,
        }).showHanaTabs,
      ).toBe(true);
    }

    // Enterprise manufacturing without an active HANA sandbox keeps Planning/Reports clean
    // (Integrations still allows connecting a brand-new HANA source)
    expect(
      getProfileConfig("enterprise_mfg", { isLive: true, hasHanaSandbox: false }).showHanaTabs,
    ).toBe(false);
    expect(
      getProfileConfig("enterprise_mfg", { isLive: true, hasHanaSandbox: true }).showHanaTabs,
    ).toBe(true);
  });

  it("enforces T8 in isHanaActiveFromCoverage so empty {} mocks NEVER activate HANA", () => {
    expect(isHanaActiveFromCoverage(null)).toBe(false);
    expect(isHanaActiveFromCoverage(undefined)).toBe(false);
    expect(isHanaActiveFromCoverage({})).toBe(false);
    expect(isHanaActiveFromCoverage({ tables_discovered: 0, mandt: "" })).toBe(false);
    expect(isHanaActiveFromCoverage({ tables_discovered: 0, mandt: "   " })).toBe(false);
    expect(isHanaActiveFromCoverage({ tables_discovered: Number.NaN })).toBe(false);
    expect(isHanaActiveFromCoverage({ tables_discovered: -1 })).toBe(false);

    // Genuine live HANA snapshots activate cleanly
    expect(isHanaActiveFromCoverage({ tables_discovered: 98, mandt: "300" })).toBe(true);
    expect(isHanaActiveFromCoverage({ tables_discovered: 1 })).toBe(true);
    expect(isHanaActiveFromCoverage({ mandt: "100" })).toBe(true);
  });

  it("persists Show All Workspaces override cleanly and reveals all hidden routes", () => {
    expect(readShowAllWorkspacesPreference()).toBe(false);
    writeShowAllWorkspacesPreference(true);
    expect(localStorage.getItem(SHOW_ALL_WORKSPACES_STORAGE_KEY)).toBe("1");
    expect(readShowAllWorkspacesPreference()).toBe(true);

    const agExpanded = getProfileConfig("ag_farm", {
      isLive: true,
      hasHanaSandbox: false,
      showAllWorkspaces: true,
    });
    expect(agExpanded.hiddenByDefaultRoutes).toHaveLength(0);
    expect(agExpanded.primaryDestinationsByArea.engineering).toContain("eng.cnc");
    expect(agExpanded.primaryDestinationsByArea.operations).toContain("ops.planning");

    writeShowAllWorkspacesPreference(false);
    expect(readShowAllWorkspacesPreference()).toBe(false);
  });

  it("includes all 51 US sales tax jurisdictions (50 states + DC) including NE, KS, MO, DC", () => {
    expect(US_STATES_TAX_TABLE).toHaveLength(51);

    const codes = US_STATES_TAX_TABLE.map((s) => s.code);
    expect(new Set(codes).size).toBe(51);
    expect(Object.keys(US_STATES_BY_CODE)).toHaveLength(51);

    // Explicitly verify key states & District of Columbia
    const ne = getUsStateInfo("NE");
    expect(ne).toBeDefined();
    expect(ne?.name).toBe("Nebraska");
    expect(ne?.defaultRatePct).toBe(5.5);
    expect(ne?.notes).toMatch(/Form 13/i);
    expect(getUsStateInfo("ne")?.code).toBe("NE");

    const ks = getUsStateInfo("KS");
    expect(ks).toBeDefined();
    expect(ks?.name).toBe("Kansas");
    expect(ks?.defaultRatePct).toBe(6.5);
    expect(ks?.lawnCareTaxable).toBe(true);

    const mo = getUsStateInfo("MO");
    expect(mo).toBeDefined();
    expect(mo?.name).toBe("Missouri");
    expect(mo?.defaultRatePct).toBe(4.225);
    expect(mo?.lawnCareTaxable).toBe(false);

    const dc = getUsStateInfo("DC");
    expect(dc).toBeDefined();
    expect(dc?.name).toBe("District of Columbia");
    expect(dc?.defaultRatePct).toBe(6.0);
    expect(dc?.uniformStatewide).toBe(true);

    // No-sales-tax states have 0% rate and null threshold
    for (const noTaxCode of ["DE", "MT", "NH", "OR"]) {
      const st = getUsStateInfo(noTaxCode);
      expect(st?.defaultRatePct).toBe(0);
      expect(st?.economicThresholdSales).toBeNull();
    }

    // Local presets cover KS / MO / NE corridors
    expect(LOCAL_JURISDICTION_PRESETS.some((p) => p.state === "KS")).toBe(true);
    expect(LOCAL_JURISDICTION_PRESETS.some((p) => p.state === "MO")).toBe(true);
    expect(LOCAL_JURISDICTION_PRESETS.some((p) => p.state === "NE")).toBe(true);
  });
});
