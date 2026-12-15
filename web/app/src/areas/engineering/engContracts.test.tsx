import React, { useEffect, useState } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import {
  AppStateProvider,
  buildHanaMetaFromCoverage,
  useAppState,
} from "../../state/AppStateContext";
import type { AuthMeResponse } from "../../api/client";
import { ToastStack } from "../../components/ToastStack";
import { PropertiesInspector } from "../../components/PropertiesInspector";
import { requiresServerCadConversion } from "../../components/BomcadViewer3D";
import { WelcomeSetupView } from "../../components/WelcomeSetupView";
import { CncGcodeView } from "./CncGcodeView";
import { ChangesEcoView } from "./ChangesEcoView";
import { EcoDetailDrawer } from "./EcoDetailDrawer";
import { FitChecksView } from "./FitChecksView";
import { MaterialsBomView } from "./MaterialsBomView";
import { PartsStageView } from "./PartsStageView";
import { PdmVaultPanel } from "./PdmVaultPanel";
import {
  READ_ONLY_CAPABILITIES,
  type BusinessProfile,
  type InspectedRecord,
  type TenantSummary,
} from "../../types/domain";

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
  authSession,
  children,
}: {
  tenant: string;
  tenants: TenantSummary[];
  hanaCoverage?: Record<string, unknown>;
  initialInspected?: InspectedRecord;
  authSession?: AuthMeResponse;
  children: React.ReactNode;
}) {
  const {
    setTenants,
    setActiveTenant,
    setIsLiveServerConnected,
    setAuthUser,
    hydrateAuthSession,
    setLiveHanaMetaForTenant,
    setInspectorOpen,
    inspect,
  } = useAppState();
  const [ready, setReady] = useState(false);

  useEffect(() => {
    setTenants(tenants);
    setActiveTenant(tenant);
    setIsLiveServerConnected(true);
    if (authSession) {
      hydrateAuthSession(authSession);
    } else {
      setAuthUser({ email: "eng@bomcad.test", display_name: "Lead Engineer" });
    }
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
    authSession,
    setTenants,
    setActiveTenant,
    setIsLiveServerConnected,
    setAuthUser,
    hydrateAuthSession,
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
    authSession?: AuthMeResponse;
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
          authSession={opts?.authSession}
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
    expect(resultCard.textContent).toContain("Rework in Place");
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
          r.path === "/api/tenants/nordhavn-hana/hana/lineage/material/NH-PUMP-900",
      ),
    ).toBe(true);
  });

  it("PartsStageView excludes CPQ meshes, isolates 3D model per part on switch, and renders right-handed axis triad", async () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = new URL(String(input), "http://localhost");
      if (url.pathname.endsWith("/master/items")) {
        return jsonResp({
          ok: true,
          data: {
            items: [
              {
                id: "PRT-WITH-CAD",
                version: 1,
                archived: false,
                data: {
                  id: "PRT-WITH-CAD",
                  sku: "PRT-WITH-CAD",
                  name: "Housing Block",
                  kind: "manufactured",
                  base_unit: "ea",
                  standard_unit_cost_6dp: "120.00",
                  default_sell_price: "240.00",
                },
              },
              {
                id: "PRT-NO-CAD",
                version: 1,
                archived: false,
                data: {
                  id: "PRT-NO-CAD",
                  sku: "PRT-NO-CAD",
                  name: "Blank Gasket",
                  kind: "purchased",
                  base_unit: "ea",
                  standard_unit_cost_6dp: "4.50",
                  default_sell_price: "9.00",
                },
              },
            ],
          },
        });
      }
      if (url.pathname.endsWith("/files")) {
        return jsonResp({
          ok: true,
          data: {
            files: [
              {
                file_id: "FILE-CPQ-999",
                filename: "cpq-quote-mesh.glb",
                mime_type: "model/gltf-binary",
                size_bytes: 2048,
                sha256: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                linked_entity_kind: "configurator_quote",
                linked_entity_id: "PRT-NO-CAD",
                pdm_state: "in_work",
                created_at: "2026-04-01T12:00:00Z",
              },
              {
                file_id: "FILE-HOUSING-1",
                filename: "PRT-WITH-CAD.glb",
                mime_type: "model/gltf-binary",
                size_bytes: 4096,
                sha256: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                linked_entity_kind: "item",
                linked_entity_id: "PRT-WITH-CAD",
                pdm_state: "released",
                revision: "B",
                created_at: "2026-04-02T12:00:00Z",
              },
            ],
          },
        });
      }
      if (url.pathname.endsWith("/ledger/stock")) {
        return jsonResp({ ok: true, data: { positions: [] } });
      }
      return jsonResp({ ok: true, data: {} });
    });

    renderLiveEng("ridgeway-cnc", "cnc_job_shop", <PartsStageView />);

    // First part loads its own 3D stage and renders right-handed triad + "Parts & 3D"
    await screen.findByTestId("webgl-3d-stage-card");
    expect(screen.getByTestId("studio-axis-triad")).toBeInTheDocument();
    expect(document.body.textContent).not.toContain("Studio Stage");
    expect(document.querySelector(".view-subtitle")).toBeNull();

    // Switch to PRT-NO-CAD: CPQ quote mesh is excluded and previous part's 3D mesh does not bleed over.
    fireEvent.click(screen.getByTestId("rail-part-PRT-NO-CAD"));
    await screen.findByTestId("cad-stage-empty-dropzone");
    expect(screen.queryByTestId("webgl-3d-stage-card")).toBeNull();
  });

  it("PdmVaultPanel blocks direct upload into Released, wires Undo Check-Out, Force Unlock, and Contains/Where-Used references", async () => {
    const requests: CapturedRequest[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = new URL(String(input), "http://localhost");
      const method = init?.method ?? "GET";
      const parsedBody =
        typeof init?.body === "string" && init.body.length > 0 ? JSON.parse(init.body) : undefined;
      requests.push({ method, path: url.pathname, search: url.search, body: parsedBody });

      if (url.pathname.endsWith("/files")) {
        return jsonResp({
          ok: true,
          data: {
            files: [
              {
                file_id: "FILE-LOCKED-1",
                filename: "spindle-shaft.step",
                mime_type: "model/step",
                size_bytes: 8192,
                sha256: "1234567890abcdef1234567890abcdef",
                linked_entity_kind: "item",
                linked_entity_id: "PRT-SHF-1",
                pdm_state: "in_work",
                revision: "",
                checked_out_by: "other-engineer@bomcad.test",
                created_at: "2026-04-05T10:00:00Z",
              },
            ],
          },
        });
      }
      if (url.pathname.endsWith("/files/FILE-LOCKED-1/undo-checkout")) {
        return jsonResp({
          ok: true,
          data: {
            file: {
              file_id: "FILE-LOCKED-1",
              filename: "spindle-shaft.step",
              pdm_state: "in_work",
              checked_out_by: null,
            },
          },
        });
      }
      if (url.pathname.endsWith("/files/FILE-LOCKED-1/force-unlock")) {
        return jsonResp({
          ok: true,
          data: {
            file: {
              file_id: "FILE-LOCKED-1",
              filename: "spindle-shaft.step",
              pdm_state: "in_work",
              checked_out_by: null,
            },
          },
        });
      }
      if (url.pathname.endsWith("/files/FILE-LOCKED-1/references")) {
        return jsonResp({
          ok: true,
          data: {
            contains: [
              {
                file_id: "FILE-CHILD-1",
                filename: "bearing-6004.step",
                revision: "A",
                pdm_state: "released",
              },
            ],
            where_used: [
              {
                file_id: "FILE-ASM-1",
                filename: "pump-assembly.step",
                revision: "C",
                pdm_state: "in_work",
              },
            ],
          },
        });
      }
      return jsonResp({ ok: true, data: {} });
    });

    const mockVaultFiles = [
      {
        file_id: "FILE-LOCKED-1",
        filename: "spindle-shaft.step",
        mime_type: "model/step",
        size_bytes: 8192,
        sha256: "1234567890abcdef1234567890abcdef",
        url: "/api/tenants/ridgeway-cnc/files/FILE-LOCKED-1",
        linked_entity_kind: "item",
        linked_entity_id: "PRT-SHF-1",
        pdm_state: "in_work",
        revision: "",
        checked_out_by: "other-engineer@bomcad.test",
        created_at: "2026-04-05T10:00:00Z",
      },
    ];

    renderLiveEng(
      "ridgeway-cnc",
      "cnc_job_shop",
      <PdmVaultPanel
        files={mockVaultFiles}
        selectedPartId=""
        active3dFileId={null}
        downloadingFileId={null}
        onLoad3dFile={vi.fn()}
        onDownloadFile={vi.fn()}
      />,
    );

    await screen.findByTestId("pdm-file-row-FILE-LOCKED-1");
    // Must format pdm_state cleanly and never display "Rev —"
    expect(document.body.textContent).toContain("In work");
    expect(document.body.textContent).not.toContain("Rev —");

    // Upload modal must block direct upload into Released
    fireEvent.click(screen.getByTestId("pdm-upload-open-btn"));
    const uploadModal = await screen.findByTestId("pdm-upload-modal");
    const stateOptions = Array.from(uploadModal.querySelectorAll("select option")).map((o) =>
      (o as HTMLOptionElement).value,
    );
    expect(stateOptions).not.toContain("released");
    fireEvent.click(screen.getByRole("button", { name: /^Cancel$/i }));

    // Open RowActionMenu overflow -> test Undo Check-Out, Force Unlock, and References
    const moreBtn = screen.getByRole("button", { name: /Actions for spindle-shaft\.step/i });
    fireEvent.click(moreBtn);
    fireEvent.click(screen.getByTestId("pdm-undo-checkout-btn-FILE-LOCKED-1"));
    await waitFor(() => {
      expect(
        requests.some(
          (r) => r.method === "POST" && r.path.endsWith("/files/FILE-LOCKED-1/undo-checkout"),
        ),
      ).toBe(true);
    });

    fireEvent.click(moreBtn);
    fireEvent.click(screen.getByTestId("pdm-force-unlock-btn-FILE-LOCKED-1"));
    await waitFor(() => {
      expect(
        requests.some(
          (r) => r.method === "POST" && r.path.endsWith("/files/FILE-LOCKED-1/force-unlock"),
        ),
      ).toBe(true);
    });

    fireEvent.click(moreBtn);
    fireEvent.click(screen.getByTestId("pdm-references-btn-FILE-LOCKED-1"));
    const refsModal = await screen.findByTestId("pdm-references-modal");
    await waitFor(() => {
      expect(refsModal.textContent).toContain("bearing-6004.step");
      expect(refsModal.textContent).toContain("pump-assembly.step");
    });
  });

  it("ChangesEcoView & EcoDetailDrawer wire ECO Packet PDF download, SLA workflow metadata, and wip_cutover_warnings on implement", async () => {
    const requests: CapturedRequest[] = [];
    const origCreateObjectURL = URL.createObjectURL;
    const origRevokeObjectURL = URL.revokeObjectURL;
    URL.createObjectURL = vi.fn(() => "blob:mock-eco-packet");
    URL.revokeObjectURL = vi.fn();

    try {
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
                  id: "PRT-HOUSING-1",
                  version: 1,
                  archived: false,
                  data: { id: "PRT-HOUSING-1", name: "Pump Housing" },
                },
              ],
            },
          });
        }
        if (url.pathname.endsWith("/master/boms") || url.pathname.endsWith("/master/work-orders")) {
          return jsonResp({ ok: true, data: { items: [] } });
        }
        if (url.pathname.endsWith("/files")) {
          return jsonResp({ ok: true, data: { files: [] } });
        }
        if (url.pathname.endsWith("/ecm/workflows")) {
          return jsonResp({ ok: true, data: { workflows: [] } });
        }
        if (url.pathname.endsWith("/members")) {
          return jsonResp({ ok: true, data: { members: [] } });
        }
        if (url.pathname.endsWith("/ecm/ecos")) {
          return jsonResp({
            ok: true,
            data: {
              ecos: [
                {
                  eco_id: "ECO-2026-42",
                  part_id: "PRT-HOUSING-1",
                  from_rev: "A",
                  to_rev: "B",
                  title: "Add o-ring groove depth",
                  status: "approved",
                  lane: "standard_ccb",
                  workflow_version: 3,
                  active_stage_name: "Manufacturing Sign-Off",
                  sla_due_at: "2026-04-01T15:00:00Z",
                  is_overdue: true,
                  escalation_role: "admin",
                },
              ],
            },
          });
        }
        if (url.pathname.endsWith("/ecm/ecos/ECO-2026-42/detail")) {
          return jsonResp({
            ok: true,
            data: {
              eco: {
                eco_id: "ECO-2026-42",
                part_id: "PRT-HOUSING-1",
                from_rev: "A",
                to_rev: "B",
                title: "Add o-ring groove depth",
                status: "approved",
                lane: "standard_ccb",
                workflow_version: 3,
                active_stage_name: "Manufacturing Sign-Off",
                sla_due_at: "2026-04-01T15:00:00Z",
                is_overdue: true,
                escalation_role: "admin",
              },
              workflow: null,
              signoffs: [],
              checklist: [],
              comments: [],
              audit_events: [],
              current_bom_lines: [],
              open_work_orders: [],
              approval_progress: {
                ready_to_approve: true,
                remaining_stages: [],
                incomplete_required_checklist_count: 0,
              },
            },
          });
        }
        if (url.pathname.endsWith("/ecm/ecos/ECO-2026-42/comments")) {
          return jsonResp({ ok: true, data: { comments: [] } });
        }
        if (url.pathname.endsWith("/ecm/ecos/ECO-2026-42/packet.pdf")) {
          return new Response(new Uint8Array([0x25, 0x50, 0x44, 0x46]), {
            status: 200,
            headers: {
              "Content-Type": "application/pdf",
              "Content-Disposition": 'attachment; filename="ECO-2026-42-packet.pdf"',
            },
          });
        }
        if (url.pathname.endsWith("/ecm/ecos/ECO-2026-42/implement")) {
          return jsonResp({
            ok: true,
            data: {
              eco: {
                eco_id: "ECO-2026-42",
                part_id: "PRT-HOUSING-1",
                from_rev: "A",
                to_rev: "B",
                title: "Add o-ring groove depth",
                status: "implemented",
              },
              held_work_orders: ["WO-901"],
              stale_nc_programs: ["O04010.nc"],
              updated_item_rev: "B",
              wip_cutover_warnings: [
                {
                  work_order_id: "WO-901",
                  message: "WO-901 already past Op 20; 4 units require rework disposition.",
                },
              ],
            },
          });
        }
        return jsonResp({ ok: true, data: {} });
      });

      renderLiveEng("ridgeway-cnc", "cnc_job_shop", <ChangesEcoView />);

      // Verify SLA & workflow metadata in Review Queue
      const row = await screen.findByTestId("eco-row-ECO-2026-42");
      expect(row.textContent).toContain("v3");
      expect(row.textContent).toContain("Manufacturing Sign-Off");
      expect(screen.getByTestId("eco-overdue-badge-ECO-2026-42")).toBeInTheDocument();
      expect(screen.getByTestId("eco-escalation-badge-ECO-2026-42")).toBeInTheDocument();

      // Open Detail Drawer -> verify SLA strip and download ECO Packet PDF
      fireEvent.click(screen.getByTestId("eco-open-detail-btn-ECO-2026-42"));
      const slaStrip = await screen.findByTestId("eco-detail-sla-strip");
      expect(slaStrip.textContent).toContain("Workflow v3");
      expect(slaStrip.textContent).toContain("Manufacturing Sign-Off");
      expect(slaStrip.textContent).toContain("Overdue SLA");

      fireEvent.click(screen.getByTestId("eco-detail-download-pdf-btn"));
      await waitFor(() => {
        expect(
          requests.some(
            (r) => r.method === "GET" && r.path.endsWith("/ecm/ecos/ECO-2026-42/packet.pdf"),
          ),
        ).toBe(true);
      });

      // Implement ECO -> verify wip_cutover_warnings surfaced clearly
      fireEvent.click(screen.getByTestId("eco-detail-implement-btn"));
      const confirmBtn = await screen.findByTestId("confirm-implement-eco-btn");
      fireEvent.click(confirmBtn);

      const warningsBox = await screen.findByTestId("eco-wip-cutover-warnings");
      expect(warningsBox.textContent).toContain("WO-901 already past Op 20");
    } finally {
      URL.createObjectURL = origCreateObjectURL;
      URL.revokeObjectURL = origRevokeObjectURL;
    }
  });

  it("FitChecksView and MaterialsBomView omit view-subtitle/prompt-echo and render clean inline Edit BOM drawer", async () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = new URL(String(input), "http://localhost");
      if (url.pathname.endsWith("/master/boms")) {
        return jsonResp({
          ok: true,
          data: {
            items: [
              {
                id: "BOM-PUMP-A",
                version: 1,
                archived: false,
                data: {
                  id: "BOM-PUMP-A",
                  company: "US01",
                  plant_id: "US01-01",
                  parent_item_id: "ASM-PUMP",
                  revision: "A",
                  base_qty: "1",
                  lines: [{ component_item_id: "PRT-SEAL-1", qty_per: "2", unit: "ea" }],
                },
              },
            ],
          },
        });
      }
      if (url.pathname.endsWith("/master/items")) {
        return jsonResp({
          ok: true,
          data: {
            items: [
              {
                id: "PRT-SEAL-1",
                version: 1,
                archived: false,
                data: {
                  id: "PRT-SEAL-1",
                  sku: "PRT-SEAL-1",
                  name: "Viton O-Ring",
                  kind: "purchased",
                  base_unit: "ea",
                  standard_unit_cost_6dp: "1.25",
                  default_sell_price: "2.50",
                },
              },
            ],
          },
        });
      }
      return jsonResp({ ok: true, data: {} });
    });

    const fit = renderLiveEng("ridgeway-cnc", "cnc_job_shop", <FitChecksView />);
    await screen.findByTestId("live-cad-fit-runner");
    expect(document.body.textContent).not.toContain("Failures listed first");
    expect(document.querySelector(".view-subtitle")).toBeNull();
    fit.unmount();

    renderLiveEng("ridgeway-cnc", "cnc_job_shop", <MaterialsBomView />);
    await screen.findByTestId("bom-explosion-table");
    expect(document.querySelector(".view-subtitle")).toBeNull();

    fireEvent.click(screen.getByTestId("bom-edit-btn"));
    const drawer = await screen.findByTestId("bom-edit-drawer");
    expect(drawer.textContent).toContain("Line #");
    expect(drawer.textContent).toContain("Add component");
    expect(drawer.textContent).not.toContain("+ + Add Component");
  });

  it("EcoDetailDrawer lets QualityInspector and Planner approve matching CCB stages and toggle checklist when can_approve_eco is false, while keeping Auditor read-only", async () => {
    const requests: CapturedRequest[] = [];
    let step1Approved = false;
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = new URL(String(input), "http://localhost");
      const method = init?.method ?? "GET";
      const parsedBody =
        typeof init?.body === "string" && init.body.length > 0 ? JSON.parse(init.body) : undefined;
      requests.push({ method, path: url.pathname, search: url.search, body: parsedBody });

      if (url.pathname.endsWith("/ecm/ecos/ECO-CCB-1/detail")) {
        return jsonResp({
          ok: true,
          data: {
            eco: {
              eco_id: "ECO-CCB-1",
              part_id: "MHC-VALVE-ASSY",
              from_rev: "A",
              to_rev: "B",
              title: "Update solenoid coil seal groove",
              status: "in_review",
              lane: "standard_ccb",
            },
            workflow: {
              workflow_id: "wf-std",
              name: "Standard CCB",
              lane: "standard_ccb",
              stages: [
                {
                  stage_id: "eng",
                  name: "Engineering Review",
                  order: 1,
                  mode: "parallel",
                  roles: ["engineer"],
                  min_approvals: 1,
                },
                {
                  stage_id: "qa",
                  name: "Quality Assurance",
                  order: 1,
                  mode: "parallel",
                  roles: ["quality_inspector"],
                  min_approvals: 1,
                },
                {
                  stage_id: "mfg",
                  name: "Manufacturing Readiness",
                  order: 2,
                  mode: "sequential",
                  roles: ["planner"],
                  min_approvals: 1,
                },
              ],
            },
            signoffs: step1Approved
              ? [
                  {
                    id: "SGN-ENG-1",
                    eco_id: "ECO-CCB-1",
                    company: "US01",
                    stage_id: "eng",
                    stage_name: "Engineering Review",
                    role: "engineer",
                    actor_id: "U-ENG",
                    actor_name: "Kelly (Engineering)",
                    decision: "approved",
                    created_at: "2026-12-14T10:00:00Z",
                  },
                  {
                    id: "SGN-QA-1",
                    eco_id: "ECO-CCB-1",
                    company: "US01",
                    stage_id: "qa",
                    stage_name: "Quality Assurance",
                    role: "quality_inspector",
                    actor_id: "U-QA",
                    actor_name: "Quinn (Quality)",
                    decision: "approved",
                    created_at: "2026-12-14T10:05:00Z",
                  },
                ]
              : [],
            checklist: [
              {
                id: "CHK-1",
                eco_id: "ECO-CCB-1",
                label: "Verify seal groove inspection plan",
                required: true,
                completed: false,
              },
            ],
            comments: [],
            audit_events: [],
            current_bom_lines: [],
            open_work_orders: [],
            approval_progress: {
              ready_to_approve: false,
              remaining_stages: ["eng", "qa", "mfg"],
              incomplete_required_checklist_count: 1,
            },
          },
        });
      }
      if (url.pathname.endsWith("/ecm/ecos/ECO-CCB-1/signoff")) {
        return jsonResp({
          ok: true,
          data: {
            signoff: { id: "SGN-1", stage_id: "qa", decision: "approved" },
            auto_approved: false,
            remaining_stages: ["eng", "mfg"],
          },
        });
      }
      if (url.pathname.endsWith("/ecm/ecos/ECO-CCB-1/checklist/CHK-1")) {
        return jsonResp({ ok: true, data: { auto_approved: false } });
      }
      if (url.pathname.endsWith("/ecm/ecos/ECO-CCB-1/comments")) {
        return jsonResp({ ok: true, data: { comments: [] } });
      }
      if (url.pathname.endsWith("/files")) {
        return jsonResp({ ok: true, data: { files: [] } });
      }
      return jsonResp({ ok: true, data: {} });
    });

    const qaRender = renderLiveEng(
      "mhc-tenant",
      "enterprise_mfg",
      <EcoDetailDrawer
        ecoId="ECO-CCB-1"
        onClose={vi.fn()}
        onOpenImplement={vi.fn()}
        workflows={[]}
        members={[]}
        liveItems={[]}
      />,
      {
        authSession: {
          email: "qa@mhc.test",
          display_name: "Quinn (Quality)",
          memberships: [
            {
              tenant_slug: "mhc-tenant",
              roles: ["QualityInspector"],
              capabilities: {
                ...READ_ONLY_CAPABILITIES,
                can_manage_quality: true,
                can_review_eco: true,
                can_write_draft: true,
                can_approve_eco: false,
                can_edit_engineering_master: false,
              },
            },
          ],
        },
      },
    );

    const qaApproveBtn = await screen.findByTestId("eco-signoff-approve-qa");
    expect(qaApproveBtn).not.toBeDisabled();
    expect(screen.queryByTestId("eco-signoff-approve-eng")).toBeNull();
    expect(screen.queryByTestId("eco-signoff-approve-mfg")).toBeNull();

    const qaChecklist = screen.getByTestId("eco-checklist-item-CHK-1") as HTMLInputElement;
    expect(qaChecklist).not.toBeDisabled();

    fireEvent.click(qaApproveBtn);
    await waitFor(() => {
      expect(
        requests.some(
          (r) =>
            r.method === "POST" &&
            r.path.endsWith("/ecm/ecos/ECO-CCB-1/signoff") &&
            (r.body as Record<string, unknown>)?.stage_id === "qa" &&
            (r.body as Record<string, unknown>)?.decision === "approved",
        ),
      ).toBe(true);
    });
    qaRender.unmount();

    const plannerWaitingRender = renderLiveEng(
      "mhc-tenant",
      "enterprise_mfg",
      <EcoDetailDrawer
        ecoId="ECO-CCB-1"
        onClose={vi.fn()}
        onOpenImplement={vi.fn()}
        workflows={[]}
        members={[]}
        liveItems={[]}
      />,
      {
        authSession: {
          email: "austin@mhc.test",
          display_name: "Austin (Planner)",
          memberships: [
            {
              tenant_slug: "mhc-tenant",
              roles: ["Planner"],
              capabilities: {
                ...READ_ONLY_CAPABILITIES,
                can_edit_planning_params: true,
                can_review_eco: true,
                can_write_draft: true,
                can_approve_eco: false,
                can_edit_engineering_master: false,
              },
            },
          ],
        },
      },
    );

    const waitingBadge = await screen.findByTestId("eco-stage-waiting-mfg");
    expect(waitingBadge).toHaveTextContent(/Waiting on Step 1/i);
    expect(screen.queryByTestId("eco-signoff-approve-mfg")).toBeNull();
    plannerWaitingRender.unmount();

    step1Approved = true;
    const plannerRender = renderLiveEng(
      "mhc-tenant",
      "enterprise_mfg",
      <EcoDetailDrawer
        ecoId="ECO-CCB-1"
        onClose={vi.fn()}
        onOpenImplement={vi.fn()}
        workflows={[]}
        members={[]}
        liveItems={[]}
      />,
      {
        authSession: {
          email: "austin@mhc.test",
          display_name: "Austin (Planner)",
          memberships: [
            {
              tenant_slug: "mhc-tenant",
              roles: ["Planner"],
              capabilities: {
                ...READ_ONLY_CAPABILITIES,
                can_edit_planning_params: true,
                can_review_eco: true,
                can_write_draft: true,
                can_approve_eco: false,
                can_edit_engineering_master: false,
              },
            },
          ],
        },
      },
    );

    const mfgApproveBtn = await screen.findByTestId("eco-signoff-approve-mfg");
    expect(mfgApproveBtn).not.toBeDisabled();
    expect(screen.queryByTestId("eco-signoff-approve-qa")).toBeNull();
    expect(screen.getByTestId("eco-checklist-item-CHK-1")).not.toBeDisabled();
    plannerRender.unmount();

    renderLiveEng(
      "mhc-tenant",
      "enterprise_mfg",
      <EcoDetailDrawer
        ecoId="ECO-CCB-1"
        onClose={vi.fn()}
        onOpenImplement={vi.fn()}
        workflows={[]}
        members={[]}
        liveItems={[]}
      />,
      {
        authSession: {
          email: "auditor@mhc.test",
          display_name: "Alex (Auditor)",
          memberships: [
            {
              tenant_slug: "mhc-tenant",
              roles: ["Auditor"],
              capabilities: { ...READ_ONLY_CAPABILITIES },
            },
          ],
        },
      },
    );

    const auditorChecklist = await screen.findByTestId("eco-checklist-item-CHK-1");
    expect(auditorChecklist).toBeDisabled();
    expect(screen.queryByTestId("eco-signoff-approve-eng")).toBeNull();
    expect(screen.queryByTestId("eco-signoff-approve-qa")).toBeNull();
    expect(screen.queryByTestId("eco-signoff-approve-mfg")).toBeNull();
  });

  it("PartsStageView does not bind mhc-valve-assy.mesh to unrelated component MHC-COMP-020 even when cad_digest matches", async () => {
    const sharedSha = "deadbeefcafebabe1234567890abcdef12345678";
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = new URL(String(input), "http://localhost");
      if (url.pathname.endsWith("/master/items")) {
        return jsonResp({
          ok: true,
          data: {
            items: [
              {
                id: "MHC-VALVE-ASSY",
                version: 1,
                archived: false,
                data: {
                  id: "MHC-VALVE-ASSY",
                  sku: "MHC-VALVE-ASSY",
                  name: "Proportional Hydraulic Control Valve",
                  kind: "manufactured",
                  cad_file: "mhc-valve-assy.mesh",
                  cad_digest: sharedSha,
                },
              },
              {
                id: "MHC-COMP-020",
                version: 1,
                archived: false,
                data: {
                  id: "MHC-COMP-020",
                  sku: "MHC-COMP-020",
                  name: "Retaining Clip",
                  kind: "purchased",
                  cad_file: "mhc-valve-assy.mesh",
                  cad_digest: sharedSha,
                },
              },
            ],
          },
        });
      }
      if (url.pathname.endsWith("/files")) {
        return jsonResp({
          ok: true,
          data: {
            files: [
              {
                file_id: "FILE-VALVE-ASSY",
                filename: "mhc-valve-assy.mesh",
                mime_type: "application/octet-stream",
                size_bytes: 16384,
                sha256: sharedSha,
                linked_entity_kind: "item",
                linked_entity_id: "MHC-VALVE-ASSY",
                pdm_state: "released",
                revision: "A",
                created_at: "2026-04-02T12:00:00Z",
              },
            ],
          },
        });
      }
      if (url.pathname.endsWith("/ledger/stock")) {
        return jsonResp({ ok: true, data: { positions: [] } });
      }
      return jsonResp({ ok: true, data: {} });
    });

    renderLiveEng("mhc-tenant", "enterprise_mfg", <PartsStageView />);

    await screen.findByTestId("webgl-3d-stage-card");
    expect(screen.getByTestId("studio-tab-vault").textContent).toContain("1");

    fireEvent.click(screen.getByTestId("rail-part-MHC-COMP-020"));
    const emptyStage = await screen.findByTestId("cad-stage-empty-dropzone");
    expect(emptyStage.textContent).toContain("No 3D model attached to this part yet");
    expect(emptyStage.textContent).not.toMatch(/\.mesh\b/i);
    expect(screen.queryByTestId("webgl-3d-stage-card")).toBeNull();
    expect(screen.getByTestId("studio-tab-vault").textContent).not.toContain("1");
  });

  it("FitChecksView verifies cad_digest against actual tenant vault SHA-256 instead of claiming Digest verified on arbitrary strings", async () => {
    const verifiedSha = "abcdef1234567890abcdef1234567890abcdef12";
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = new URL(String(input), "http://localhost");
      if (url.pathname.endsWith("/master/items")) {
        return jsonResp({
          ok: true,
          data: {
            items: [
              {
                id: "PRT-VERIFIED",
                version: 1,
                archived: false,
                data: {
                  id: "PRT-VERIFIED",
                  name: "Verified Valve Body",
                  cad_digest: verifiedSha,
                },
              },
              {
                id: "PRT-UNVERIFIED",
                version: 1,
                archived: false,
                data: {
                  id: "PRT-UNVERIFIED",
                  name: "Arbitrary Digest Component",
                  cad_digest: "not-in-vault-digest-123456",
                },
              },
              {
                id: "PRT-NONE",
                version: 1,
                archived: false,
                data: {
                  id: "PRT-NONE",
                  name: "Plain Fastener",
                },
              },
            ],
          },
        });
      }
      if (url.pathname.endsWith("/files")) {
        return jsonResp({
          ok: true,
          data: {
            files: [
              {
                file_id: "FILE-REAL-1",
                filename: "prt-verified.step",
                mime_type: "model/step",
                size_bytes: 8192,
                sha256: verifiedSha,
                linked_entity_kind: "item",
                linked_entity_id: "PRT-VERIFIED",
                pdm_state: "released",
                created_at: "2026-04-03T10:00:00Z",
              },
            ],
          },
        });
      }
      return jsonResp({ ok: true, data: {} });
    });

    renderLiveEng("mhc-tenant", "enterprise_mfg", <FitChecksView />);

    const registry = await screen.findByTestId("cad-digest-registry");
    await waitFor(() => {
      expect(registry.textContent).toContain("2 / 4 Verified");
    });
    expect(screen.getByTestId("cad-digest-row-PRT-VERIFIED").textContent).toContain("Digest verified");
    expect(screen.getByTestId("cad-digest-row-PRT-UNVERIFIED").textContent).toContain("Unverified");
    expect(screen.getByTestId("cad-digest-row-PRT-UNVERIFIED").textContent).not.toContain(
      "Digest verified",
    );
    expect(screen.getByTestId("cad-digest-row-PRT-NONE").textContent).toContain("No CAD digest");
  });

  it("PartsStageView and PdmVaultPanel accept .obj and .gltf, hide internal .MESH, unify Upload 3D File label, and hide toolbar and No CAD bounds on empty 3D stage", async () => {
    expect(requiresServerCadConversion("bracket.obj")).toBe(true);
    expect(requiresServerCadConversion("enclosure.gltf")).toBe(true);

    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = new URL(String(input), "http://localhost");
      if (url.pathname.endsWith("/master/items")) {
        return jsonResp({ ok: true, data: { items: [] } });
      }
      if (url.pathname.endsWith("/files")) {
        return jsonResp({ ok: true, data: { files: [] } });
      }
      if (url.pathname.endsWith("/ledger/stock")) {
        return jsonResp({ ok: true, data: { positions: [] } });
      }
      return jsonResp({ ok: true, data: {} });
    });

    const partsRender = renderLiveEng("blank-shop", "hardware_d2c", <PartsStageView />);

    const emptyDropzone = await screen.findByTestId("cad-stage-empty-dropzone");
    expect(emptyDropzone.textContent).toContain("STEP, 3MF, glTF/GLB, STL, or OBJ");
    expect(emptyDropzone.textContent).not.toMatch(/\.mesh\b/i);
    expect(document.body.textContent).not.toContain("No CAD bounds");
    expect(screen.queryByTestId("studio-bounds-pill")).toBeNull();
    expect(screen.queryByTestId("studio-floating-dock")).toBeNull();
    expect(screen.queryByTestId("studio-axis-triad")).toBeNull();

    // Header and empty-state upload controls share the unified Upload 3D File label and accept .obj and .gltf
    const uploadLabels = screen.getAllByText("Upload 3D File");
    expect(uploadLabels.length).toBeGreaterThanOrEqual(2);
    expect(screen.queryByText("Upload CAD")).toBeNull();

    const headerInput = screen.getByTestId("cad-file-upload-input") as HTMLInputElement;
    expect(headerInput.accept).toContain(".obj");
    expect(headerInput.accept).toContain(".gltf");
    expect(headerInput.accept).not.toContain(".mesh");

    const emptyInput = screen.getByTestId("cad-empty-upload-input") as HTMLInputElement;
    expect(emptyInput.accept).toContain(".obj");
    expect(emptyInput.accept).toContain(".gltf");
    expect(emptyInput.accept).not.toContain(".mesh");

    partsRender.unmount();

    const pdmFiles = [
      {
        file_id: "FILE-OBJ-1",
        filename: "impeller.obj",
        mime_type: "model/obj",
        size_bytes: 4096,
        sha256: "11112222333344445555666677778888",
        url: "/api/tenants/blank-shop/files/FILE-OBJ-1",
        linked_entity_kind: "item",
        linked_entity_id: "PRT-1",
        pdm_state: "in_work",
        revision: "A",
        created_at: "2026-04-05T10:00:00Z",
      },
      {
        file_id: "FILE-GLTF-1",
        filename: "housing.gltf",
        mime_type: "model/gltf+json",
        size_bytes: 6144,
        sha256: "9999aaaabbbbccccddddeeeeffff0000",
        url: "/api/tenants/blank-shop/files/FILE-GLTF-1",
        linked_entity_kind: "item",
        linked_entity_id: "PRT-2",
        pdm_state: "in_work",
        revision: "A",
        created_at: "2026-04-05T10:00:00Z",
      },
    ];

    renderLiveEng(
      "blank-shop",
      "hardware_d2c",
      <PdmVaultPanel
        files={pdmFiles}
        selectedPartId=""
        active3dFileId={null}
        downloadingFileId={null}
        onLoad3dFile={vi.fn()}
        onDownloadFile={vi.fn()}
      />,
    );

    expect(await screen.findByTestId("pdm-view-3d-btn-FILE-OBJ-1")).toBeInTheDocument();
    expect(screen.getByTestId("pdm-view-3d-btn-FILE-GLTF-1")).toBeInTheDocument();

    fireEvent.click(screen.getByTestId("pdm-upload-open-btn"));
    const uploadModal = await screen.findByTestId("pdm-upload-modal");
    expect(uploadModal.textContent).not.toMatch(/\.mesh\b/i);
    const pdmInput = screen.getByTestId("pdm-upload-file-input") as HTMLInputElement;
    expect(pdmInput.accept).toContain(".obj");
    expect(pdmInput.accept).toContain(".gltf");
    expect(pdmInput.accept).not.toContain(".mesh");
  });

  it("WelcomeSetupView demotes access token on first launch, adapts quick-start actions by business type, and keeps sample pills inline", () => {
    const qcAuth = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    const authRender = render(
      <QueryClientProvider client={qcAuth}>
        <AppStateProvider>
          <WelcomeSetupView mode="auth" />
        </AppStateProvider>
      </QueryClientProvider>,
    );

    const authTabs = screen.getAllByRole("tab");
    expect(authTabs.map((t) => t.textContent)).toEqual(["Create Account", "Sign In"]);
    const tokenDisclosure = screen.getByTestId("welcome-token-disclosure") as HTMLDetailsElement;
    expect(tokenDisclosure.open).toBe(false);
    expect(tokenDisclosure.textContent).toContain("Have an access token?");
    authRender.unmount();

    const qcOnboard = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    render(
      <QueryClientProvider client={qcOnboard}>
        <AppStateProvider>
          <WelcomeSetupView mode="onboarding" />
        </AppStateProvider>
      </QueryClientProvider>,
    );

    // Default hardware_d2c profile shows CAD upload and manufacturing CSV import
    expect(screen.getByTestId("quick-jump-upload-cad")).toHaveTextContent("Upload 3D CAD Files");
    expect(screen.getByTestId("quick-jump-import-mfg-csv")).toHaveTextContent(
      "Import Parts / BOM / Stock CSV",
    );

    // Switching to Farm / Agriculture hides CAD upload and shows PcMars / QuickBooks import
    fireEvent.click(screen.getByTestId("onboarding-profile-ag_farm"));
    expect(screen.queryByTestId("quick-jump-upload-cad")).toBeNull();
    expect(screen.queryByTestId("quick-jump-import-mfg-csv")).toBeNull();
    expect(screen.getByTestId("quick-jump-import-books")).toHaveTextContent(
      "Import PcMars / QuickBooks",
    );

    // Switching to CNC Job Shop restores manufacturing CSV and CAD quick starts
    fireEvent.click(screen.getByTestId("onboarding-profile-cnc_job_shop"));
    expect(screen.getByTestId("quick-jump-upload-cad")).toBeInTheDocument();
    expect(screen.getByTestId("quick-jump-import-mfg-csv")).toBeInTheDocument();

    // Sample company headers stay single-line with bottom breathing room
    const mfgHeader = screen.getByTestId("sample-card-header-enterprise_mfg");
    expect(mfgHeader.style.flexWrap).toBe("nowrap");
    expect(mfgHeader.textContent).toContain("Midwest Hydraulic Controls");
    expect(mfgHeader.textContent).toContain("Multi-Plant MRP");
    const onboardingShell = screen.getByTestId("welcome-onboarding-view");
    expect(parseInt(onboardingShell.style.paddingBottom, 10)).toBeGreaterThanOrEqual(32);
  });
});
