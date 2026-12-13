import React, { useEffect, useState } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import {
  AppStateProvider,
  buildHanaMetaFromCoverage,
  useAppState,
} from "../../state/AppStateContext";
import { ToastStack } from "../../components/ToastStack";
import { PropertiesInspector } from "../../components/PropertiesInspector";
import { CncGcodeView } from "./CncGcodeView";
import { ChangesEcoView } from "./ChangesEcoView";
import { PartsStageView } from "./PartsStageView";
import type { BusinessProfile, InspectedRecord, TenantSummary } from "../../types/domain";

interface CapturedRequest {
  method: string;
  path: string;
  search: string;
  body: unknown;
}

function jsonResp(data: unknown, status = 200) {
  return new Response(JSON.stringify(data), {
    status,
    headers: { "Content-Type": "application/json" },
  });
}

function makeTenant(slug: string, profile: BusinessProfile, companies = ["US01"]): TenantSummary {
  return {
    slug,
    legal_name: `${slug} Engineering`,
    business_profile: profile,
    schema_version: 2,
    last_seq: 25,
    event_count: 25,
    companies,
    wal_mode: true,
    reader_pool_size: 4,
  };
}

function LiveEngBoot({
  tenant,
  tenants,
  hanaCoverage,
  initialInspected,
  children,
}: {
  tenant: string;
  tenants: TenantSummary[];
  hanaCoverage?: Record<string, unknown>;
  initialInspected?: InspectedRecord;
  children: React.ReactNode;
}) {
  const {
    setTenants,
    setActiveTenant,
    setIsLiveServerConnected,
    setAuthUser,
    setLiveHanaMetaForTenant,
    setInspectorOpen,
    inspect,
  } = useAppState();
  const [ready, setReady] = useState(false);

  useEffect(() => {
    setTenants(tenants);
    setActiveTenant(tenant);
    setIsLiveServerConnected(true);
    setAuthUser({ email: "eng@bomcad.test", display_name: "Lead Engineer" });
    setInspectorOpen(true);
    if (hanaCoverage) {
      setLiveHanaMetaForTenant(
        tenant,
        buildHanaMetaFromCoverage(hanaCoverage, tenant, tenants[0]?.companies ?? []),
      );
    } else {
      setLiveHanaMetaForTenant(tenant, null);
    }
    if (initialInspected) {
      inspect(initialInspected);
    }
    setReady(true);
  }, [
    tenant,
    tenants,
    hanaCoverage,
    initialInspected,
    setTenants,
    setActiveTenant,
    setIsLiveServerConnected,
    setAuthUser,
    setLiveHanaMetaForTenant,
    setInspectorOpen,
    inspect,
  ]);

  if (!ready) return null;
  return (
    <>
      {children}
      <ToastStack />
    </>
  );
}

function renderLiveEng(
  tenant: string,
  profile: BusinessProfile,
  node: React.ReactNode,
  opts?: {
    companies?: string[];
    hanaCoverage?: Record<string, unknown>;
    initialInspected?: InspectedRecord;
  },
) {
  const qc = new QueryClient({
    defaultOptions: { queries: { retry: false } },
  });
  const tenants = [makeTenant(tenant, profile, opts?.companies ?? ["US01"])];
  return render(
    <QueryClientProvider client={qc}>
      <AppStateProvider>
        <LiveEngBoot
          tenant={tenant}
          tenants={tenants}
          hanaCoverage={opts?.hanaCoverage}
          initialInspected={opts?.initialInspected}
        >
          {node}
        </LiveEngBoot>
      </AppStateProvider>
    </QueryClientProvider>,
  );
}

describe("Engineering Area & Inspector Live HTTP Wire-Contract Suite", () => {
  afterEach(() => {
    vi.restoreAllMocks();
    localStorage.clear();
  });

  it("CncGcodeView reads res.analysis.tools and res.staleness (NEVER top-level res.tools)", async () => {
    let callCount = 0;
    const requests: CapturedRequest[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = new URL(String(input), "http://localhost");
      const method = init?.method ?? "GET";
      const parsedBody =
        typeof init?.body === "string" && init.body.length > 0 ? JSON.parse(init.body) : undefined;
      requests.push({ method, path: url.pathname, search: url.search, body: parsedBody });

      if (url.pathname.endsWith("/master/items")) {
        return jsonResp({
          ok: true,
          data: {
            items: [
              {
                id: "PRT-BRK-10",
                version: 1,
                archived: false,
                data: {
                  id: "PRT-BRK-10",
                  name: "Billet Spindle Bracket",
                  description: "7075-T6 Aluminum",
                  cad_digest: "deadbeef1234567890abcdef12345678",
                },
              },
            ],
          },
        });
      }
      if (url.pathname.endsWith("/files")) {
        return jsonResp({ ok: true, data: { files: [] } });
      }
      if (url.pathname.endsWith("/cad/nc-analyze")) {
        callCount += 1;
        return jsonResp({
          ok: true,
          data: {
            // Decoy top-level `tools` MUST be ignored in favor of `analysis.tools`!
            tools: [{ tool_number: 99, comment: "DECOY_TOP_LEVEL_TOOL_NEVER_RENDER" }],
            analysis: {
              program_number: "O09999",
              program_kind: "mill_3axis",
              work_offsets: ["G54", "G55"],
              estimated_cycle_time_min: 14.5,
              tools: [
                {
                  tool_number: 7,
                  comment: "1/2 Carbide 5-Flute Finisher",
                  spindle_rpms: [11000],
                  feed_rates: [65.0],
                  estimated_time_min: 14.5,
                },
              ],
            },
            staleness:
              callCount === 1
                ? {
                    status: "stale",
                    embedded_sha256: "0000111122223333",
                    expected_cad_sha256: "deadbeef1234567890abcdef12345678",
                  }
                : {
                    status: "fresh",
                    embedded_sha256: "deadbeef1234567890abcdef12345678",
                    expected_cad_sha256: "deadbeef1234567890abcdef12345678",
                  },
          },
        });
      }
      return jsonResp({ ok: true, data: {} });
    });

    renderLiveEng("ridgeway-cnc", "cnc_job_shop", <CncGcodeView />);

    await waitFor(() => {
      expect(screen.getByText(/PRT-BRK-10/)).toBeInTheDocument();
    });

    // First analyze -> reads `res.analysis.tools` + `res.staleness` (stale)
    fireEvent.click(screen.getByRole("button", { name: /Analyze Program/i }));

    await waitFor(() => {
      expect(screen.getByText("1/2 Carbide 5-Flute Finisher")).toBeInTheDocument();
    });
    expect(screen.getByText("T07")).toBeInTheDocument();
    expect(screen.getByText("14.5 min")).toBeInTheDocument();
    expect(document.body.textContent).not.toContain("DECOY_TOP_LEVEL_TOOL_NEVER_RENDER");

    const banner = screen.getByTestId("nc-staleness-banner");
    expect(banner.textContent).toContain("CAM Program Stale vs Current CAD Revision");
    expect(banner.textContent).toContain("0000111122223333");

    const ncReq = requests.find((r) => r.path.endsWith("/cad/nc-analyze"))!;
    expect(ncReq.body).toMatchObject({
      expected_cad_sha256: "deadbeef1234567890abcdef12345678",
    });

    // Second analyze -> fresh staleness status updates banner cleanly
    fireEvent.click(screen.getByRole("button", { name: /Analyze Program/i }));
    await waitFor(() => {
      expect(screen.getByTestId("nc-staleness-banner").textContent).toContain(
        "CAM Toolpath Verified Against Current CAD Revision",
      );
    });
  });

  it("ChangesEcoView sends process_kind (NEVER process) to /cad/compare-eco and renders returned blast radius", async () => {
    const requests: CapturedRequest[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = new URL(String(input), "http://localhost");
      const method = init?.method ?? "GET";
      const parsedBody =
        typeof init?.body === "string" && init.body.length > 0 ? JSON.parse(init.body) : undefined;
      requests.push({ method, path: url.pathname, search: url.search, body: parsedBody });

      if (url.pathname.endsWith("/master/items")) {
        return jsonResp({
          ok: true,
          data: {
            items: [
              {
                id: "PRT-SHF-405",
                version: 1,
                archived: false,
                data: { id: "PRT-SHF-405", name: "Drive Shaft" },
              },
            ],
          },
        });
      }
      if (url.pathname.endsWith("/files")) {
        return jsonResp({ ok: true, data: { files: [] } });
      }
      if (url.pathname.endsWith("/ecm/ecos")) {
        return jsonResp({ ok: true, data: { ecos: [] } });
      }
      if (url.pathname.endsWith("/cad/compare-eco")) {
        return jsonResp({
          ok: true,
          data: {
            compare_ms: 12.4,
            compare_summary: {
              added_mm3: 0,
              removed_mm3: 325.4,
              moved_mm: 0.08,
              words: "Removed 325.4 mm3 shoulder relief; 4 WIP units reworkable at Op 20.",
            },
            blast_radius: {
              part_id: "PRT-SHF-405",
              from_rev: "D",
              to_rev: "E",
              process_kind: "subtractive_cnc",
              geometry: { added_mm3: 0, removed_mm3: 325.4, moved_mm: 0.08 },
              financial_impact: {
                currency: "USD",
                scrap_writeoff: "0.00",
                rework_cost: "640.00",
                po_exposure: "1200.00",
                total_transition_cost: "640.00",
                total_financial_exposure: "1840.00",
              },
              affected_work_orders: [
                {
                  work_order_id: "WO-771",
                  plant: "RW-01",
                  status: "in_progress",
                  recommended_disposition: "rework_in_place",
                  scrap_writeoff: "0.00",
                  rework_cost: "640.00",
                  rationale: "Relief cut salvable at Op 20 without scrapping bar stock",
                  wip_split: {
                    affected_op_seq: 20,
                    qty_past_affected_op: "0",
                    qty_raw_unstarted: "4",
                  },
                },
              ],
              affected_po_lines: [{ po_id: "PO-4418" }],
              affected_stock: [{ lot_id: "HT-1" }],
            },
          },
        });
      }
      return jsonResp({ ok: true, data: {} });
    });

    renderLiveEng("ridgeway-cnc", "cnc_job_shop", <ChangesEcoView />);

    fireEvent.click(screen.getByRole("button", { name: /Compute ECO Blast-Radius/i }));

    const resultCard = await screen.findByTestId("live-eco-blast-radius-result");
    expect(resultCard.textContent).toContain("$640.00");
    expect(resultCard.textContent).toContain("$1,840.00");
    expect(resultCard.textContent).toContain("WO-771");
    expect(resultCard.textContent).toContain("rework_in_place");
    expect(resultCard.textContent).toContain("Relief cut salvable at Op 20");

    const ecoReq = requests.find((r) => r.path.endsWith("/cad/compare-eco"))!;
    expect(ecoReq.body).toMatchObject({
      process_kind: "subtractive_cnc",
    });
    expect(ecoReq.body as Record<string, unknown>).not.toHaveProperty("process");
  });

  it("PartsStageView renders live /hana/engineering/plm Nordhavn data (zero BKQ_* leaks) and keeps T9 validate-plant-2010-order-btn mounted even on empty PLM", async () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = new URL(String(input), "http://localhost");
      if (url.pathname.endsWith("/master/items")) {
        return jsonResp({
          ok: true,
          data: {
            items: [
              {
                id: "NH-PUMP-900",
                version: 1,
                archived: false,
                data: {
                  id: "NH-PUMP-900",
                  name: "Nordhavn Marine Impeller Housing",
                  kind: "manufactured",
                  revision: "04",
                  description: "Duplex 2205 Stainless",
                  standard_unit_cost_6dp: "1450.00",
                },
              },
            ],
          },
        });
      }
      if (url.pathname.endsWith("/ledger/stock")) {
        return jsonResp({ ok: true, data: { positions: [] } });
      }
      if (url.pathname.endsWith("/files")) {
        return jsonResp({ ok: true, data: { files: [] } });
      }
      if (url.pathname.endsWith("/hana/engineering/plm")) {
        return jsonResp({
          ok: true,
          data: {
            dms_documents: [
              {
                dokar: "DRW",
                doknr: "DRW-NH-PUMP-900",
                dokvr: "04",
                dokst: "RL",
                description: "Nordhavn Marine Pump Housing Rev 04",
                linked_object_type: "MARA",
                linked_object_key: "NH-PUMP-900",
                is_released: true,
              },
            ],
            classifications: [
              {
                object_key: "NH-PUMP-900",
                class_type: "001",
                class_name: "MARINE_VALVE",
                attributes: [{ atnam: "Z_DNV_CLASS", value: "DNV-GL-2026" }],
              },
            ],
            material_plant_statuses: [
              {
                matnr: "NH-PUMP-900",
                werks: "SE20",
                mmsta: "04",
                mmstd: "2026-06-01",
                revlv: "04",
                status_description: "Blocked in Gothenburg Plant SE20",
                blocks_procurement: true,
                blocks_production: true,
              },
            ],
            revlv_drift_findings: [
              {
                code: "PLM-CROSS-PLANT-REVLV-DRIFT",
                object_id: "NH-PUMP-900",
                message: "Plant SE20 Rev 04 drifts from Plant DK10 Rev 02",
              },
            ],
          },
        });
      }
      return jsonResp({ ok: true, data: {} });
    });

    const nordhavnCoverage = {
      sid: "NHP",
      mandt: "300",
      schema: "SAPHANADB",
      tables_discovered: 98,
      tables_imported: 98,
      companies: ["DK10", "SE20"],
      plants: ["DK10", "SE20"],
    };

    const first = renderLiveEng("nordhavn-hana", "enterprise_mfg", <PartsStageView />, {
      companies: ["DK10"],
      hanaCoverage: nordhavnCoverage,
    });

    const plmPanel = await screen.findByTestId("hana-plm-panel");
    await waitFor(() => {
      expect(plmPanel.textContent).toContain("DRW-NH-PUMP-900");
    });

    expect(plmPanel.textContent).toContain("Z_DNV_CLASS");
    expect(plmPanel.textContent).toContain("DNV-GL-2026");
    expect(plmPanel.textContent).toContain("Blocked in Gothenburg Plant SE20");
    expect(plmPanel.textContent).toContain("Plant SE20 Rev 04 drifts from Plant DK10 Rev 02");

    // ZERO hardcoded BKQ_* leakage in live mode!
    expect(document.body.textContent).not.toContain("BK-HSG-400");
    expect(document.body.textContent).not.toContain("BK-SEAL-VITON-70");
    expect(document.body.textContent).not.toContain("CAD-BK-HSG-400");

    // T9: validate-plant-2010-order-btn mounted and dynamically prefilled with SE20
    const validateBtn = screen.getByTestId("validate-plant-2010-order-btn");
    expect(validateBtn).toBeInTheDocument();
    expect(validateBtn.textContent).toContain("SE20");

    first.unmount();

    // T9 Regression Guard: even when /hana/engineering/plm returns empty `{}`,
    // validate-plant-2010-order-btn MUST remain mounted!
    vi.spyOn(globalThis, "fetch").mockImplementation(async () => jsonResp({ ok: true, data: {} }));
    renderLiveEng("nordhavn-hana", "enterprise_mfg", <PartsStageView />, {
      companies: ["DK10"],
      hanaCoverage: nordhavnCoverage,
    });
    expect(await screen.findByTestId("validate-plant-2010-order-btn")).toBeInTheDocument();
  });

  it("PropertiesInspector calls live GET /hana/lineage/{entity}/{id} when hanaLineageRef is present", async () => {
    const requests: CapturedRequest[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = new URL(String(input), "http://localhost");
      requests.push({ method: init?.method ?? "GET", path: url.pathname, search: url.search, body: undefined });

      if (url.pathname.endsWith("/hana/lineage/material/NH-PUMP-900")) {
        return jsonResp({
          ok: true,
          data: {
            sap_table: "MARA",
            sap_key: "300 / NH-PUMP-900",
            mandt: "300",
            pii_masked: true,
            scaling_note: "MARA / MARC Live Lineage",
            zz_extensions: {
              ZZ_MARINE_CERT: "DNV-GL-2026",
              ZZ_ALLOY_HEAT: "DUPLEX-2205-DK",
            },
            raw_columns: {
              MATNR: "NH-PUMP-900",
              MTART: "FERT",
              MEINS: "EA",
            },
          },
        });
      }
      return jsonResp({ ok: true, data: {} });
    });

    const record: InspectedRecord = {
      id: "NH-PUMP-900",
      kind: "CAD Machined",
      area: "engineering",
      title: "Nordhavn Marine Pump Housing (Rev 04)",
      status: { label: "Fit In Range", tone: "green" },
      deepLink: "bomcad://nordhavn-hana/engineering/parts/NH-PUMP-900",
      hanaLineageRef: { entity: "material", id: "NH-PUMP-900" },
      sections: [
        {
          title: "Geometry",
          items: [{ label: "Alloy", value: "Duplex 2205" }],
        },
      ],
    };

    renderLiveEng("nordhavn-hana", "enterprise_mfg", <PropertiesInspector />, {
      companies: ["DK10"],
      initialInspected: record,
    });

    const lineageSection = await screen.findByTestId("inspector-sap-lineage");
    expect(lineageSection.textContent).toContain("MARA");
    expect(lineageSection.textContent).toContain("MANDT 300");
    expect(lineageSection.textContent).toContain("PII MASKED");

    const zzBlock = screen.getByTestId("inspector-zz-extensions");
    expect(zzBlock.textContent).toContain("ZZ_MARINE_CERT");
    expect(zzBlock.textContent).toContain("DNV-GL-2026");

    // Expand raw columns drawer and assert preserved SAP columns render
    fireEvent.click(screen.getByTestId("inspector-raw-columns-toggle"));
    const rawCols = await screen.findByTestId("inspector-raw-columns");
    expect(rawCols.textContent).toContain("MTART");
    expect(rawCols.textContent).toContain("FERT");

    // Verify exact live HTTP GET path
    expect(
      requests.some(
        (r) =>
          r.method === "GET" &&
          r.path === "/api/v2/tenants/nordhavn-hana/hana/lineage/material/NH-PUMP-900",
      ),
    ).toBe(true);
  });
});
