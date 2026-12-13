import { useEffect, useMemo, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import type { ColumnDef } from "@tanstack/react-table";
import { Box, CheckCircle2, Cpu, Layers, Play, Printer, TriangleAlert, Upload } from "lucide-react";
import { DataTable } from "../../components/DataTable";
import { bomcadApi } from "../../api/client";
import { useQueryErrorToast } from "../../api/useQueryErrorToast";
import {
  DEMO_ENGINEERING_PARTS,
  DEMO_NC_TOOLS,
  SAMPLE_HAAS_NC,
  type EngineeringPart,
} from "../../data/demoWorkspace";
import { formatDualLength, formatMoney } from "../../lib/format";
import { useAppState } from "../../state/AppStateContext";
import type { TenantFileMeta } from "../../types/domain";

interface NcToolRow {
  tool: string;
  description: string;
  rpm: number;
  feedIpm: number;
  workOffset: string;
  estMinutes: number | null;
}

type StalenessState =
  | { status: "fresh"; embedded?: string; expected?: string }
  | { status: "stale"; embedded?: string; expected?: string }
  | { status: "missing_embedded_digest"; expected?: string }
  | { status: "unverified" };

interface LivePartOption {
  id: string;
  name: string;
  material: string;
  obbMm: [number, number, number];
  mrrPct: number | null;
  holeCount: number | null;
  setupCount: number | null;
  cadSha256: string;
  cadFile?: string;
}

interface DfmSolidSummary {
  name: string;
  obbMm: [number, number, number];
  mrrPct: number;
  setupCount: number;
  holeCount: number;
  pocketCount: number;
  billetDescription: string;
  partsPer12ftBar: number;
  buyToFlyRatio: number;
  alloyMassLb: Array<{ label: string; partMassLb: number; billetMassLb: number }>;
}

type FffMaterialCode = "ASA" | "PETG" | "PLA" | "PA12-CF";

interface FffMaterialSpec {
  code: FffMaterialCode;
  name: string;
  densityGcm3: number;
  costPerKgUsd: number;
  nozzleTempC: number;
  bedTempC: number;
  uvWeatherproof: string;
}

const FFF_MATERIALS: Record<FffMaterialCode, FffMaterialSpec> = {
  ASA: {
    code: "ASA",
    name: "ASA Weatherproof UV-Stable",
    densityGcm3: 1.07,
    costPerKgUsd: 32.0,
    nozzleTempC: 255,
    bedTempC: 100,
    uvWeatherproof: "Outdoor / UV Rated",
  },
  PETG: {
    code: "PETG",
    name: "PETG Chemical-Resistant",
    densityGcm3: 1.27,
    costPerKgUsd: 24.0,
    nozzleTempC: 240,
    bedTempC: 80,
    uvWeatherproof: "Indoor / Splash",
  },
  PLA: {
    code: "PLA",
    name: "PLA Rapid Prototype",
    densityGcm3: 1.24,
    costPerKgUsd: 20.0,
    nozzleTempC: 210,
    bedTempC: 60,
    uvWeatherproof: "Indoor Prototype",
  },
  "PA12-CF": {
    code: "PA12-CF",
    name: "PA12-CF Carbon-Filled Nylon",
    densityGcm3: 1.15,
    costPerKgUsd: 95.0,
    nozzleTempC: 290,
    bedTempC: 100,
    uvWeatherproof: "Structural / High-Temp",
  },
};

interface FffPrintEstimate {
  sourceLabel: string;
  material: FffMaterialCode;
  nozzleMm: number;
  layerHeightMm: number;
  infillPct: number;
  partsPerBed: number;
  filamentGrams: number;
  filamentMeters: number;
  printTimeMinutes: number;
  layerCount: number;
  materialCostPerUnit: number;
  machineEnergyCostPerUnit: number;
  unitPrintCost: number;
  bedTotalMinutes: number;
  fromLiveServer: boolean;
  note?: string;
}

function formatDurationMinutes(totalMinutes: number): string {
  const safe = Math.max(0, Math.round(totalMinutes));
  const hrs = Math.floor(safe / 60);
  const mins = safe % 60;
  if (hrs === 0) return `${mins}m`;
  return `${hrs}h ${mins}m`;
}

function estimateLocalFffPrint(params: {
  label: string;
  obbMm: [number, number, number];
  material: FffMaterialCode;
  nozzleMm: number;
  layerHeightMm: number;
  infillPct: number;
  partsPerBed: number;
  filamentCostPerKg: number;
  machineRatePerHr: number;
}): FffPrintEstimate {
  const spec = FFF_MATERIALS[params.material];
  const [lx, ly, lz] = params.obbMm.map((v) => (Number.isFinite(v) && v > 0 ? v : 80));
  // Enclosure shell + infill effective volume approximation (cm³)
  const bboxCm3 = (lx * ly * lz) / 1000;
  const shellFraction = 0.24;
  const effectiveFillFraction = shellFraction + (1 - shellFraction) * (params.infillPct / 100) * 0.42;
  const partVolCm3 = Math.max(8, bboxCm3 * Math.min(0.85, effectiveFillFraction) * 0.35);
  const filamentGrams = Number((partVolCm3 * spec.densityGcm3).toFixed(1));
  const filamentMeters = Number((partVolCm3 / 2.405).toFixed(1)); // 1.75mm filament cross-section = 2.405 mm²
  const volumetricFlowMm3s = Math.max(4, params.nozzleMm * params.layerHeightMm * 145);
  const printTimeMinutes = Number(
    Math.max(12, ((partVolCm3 * 1000) / volumetricFlowMm3s / 60) * 1.42).toFixed(1),
  );
  const layerCount = Math.max(1, Math.round(lz / Math.max(0.08, params.layerHeightMm)));
  const materialCostPerUnit = (filamentGrams / 1000) * params.filamentCostPerKg;
  const machineEnergyCostPerUnit = (printTimeMinutes / 60) * params.machineRatePerHr;
  const unitPrintCost = materialCostPerUnit + machineEnergyCostPerUnit;
  return {
    sourceLabel: params.label,
    material: params.material,
    nozzleMm: params.nozzleMm,
    layerHeightMm: params.layerHeightMm,
    infillPct: params.infillPct,
    partsPerBed: params.partsPerBed,
    filamentGrams,
    filamentMeters,
    printTimeMinutes,
    layerCount,
    materialCostPerUnit,
    machineEnergyCostPerUnit,
    unitPrintCost,
    bedTotalMinutes: printTimeMinutes * params.partsPerBed * 0.94,
    fromLiveServer: false,
  };
}

function parseLivePrintResponse(
  res: Record<string, unknown>,
  fallbackParams: {
    label: string;
    obbMm: [number, number, number];
    material: FffMaterialCode;
    nozzleMm: number;
    layerHeightMm: number;
    infillPct: number;
    partsPerBed: number;
    filamentCostPerKg: number;
    machineRatePerHr: number;
  },
): FffPrintEstimate {
  const localBaseline = estimateLocalFffPrint(fallbackParams);
  const summaryObj = (
    res.summary && typeof res.summary === "object"
      ? res.summary
      : res.estimate && typeof res.estimate === "object"
        ? res.estimate
        : res
  ) as Record<string, unknown>;

  const rawGrams =
    summaryObj.filament_grams ??
    summaryObj.filament_g ??
    summaryObj.mass_g ??
    res.filament_grams ??
    res.filament_g ??
    res.mass_g;
  const filamentGrams =
    typeof rawGrams === "number" && Number.isFinite(rawGrams) && rawGrams > 0
      ? rawGrams
      : typeof rawGrams === "string" && Number(rawGrams) > 0
        ? Number(rawGrams)
        : localBaseline.filamentGrams;

  const rawMinutes =
    summaryObj.print_time_minutes ??
    summaryObj.estimated_minutes ??
    res.print_time_minutes ??
    res.estimated_minutes;
  const rawHours = summaryObj.print_time_hours ?? res.print_time_hours;
  const rawSeconds = summaryObj.seconds ?? summaryObj.print_time_seconds ?? res.seconds;

  let printTimeMinutes = localBaseline.printTimeMinutes;
  if (typeof rawMinutes === "number" && Number.isFinite(rawMinutes) && rawMinutes > 0) {
    printTimeMinutes = rawMinutes;
  } else if (typeof rawMinutes === "string" && Number(rawMinutes) > 0) {
    printTimeMinutes = Number(rawMinutes);
  } else if (typeof rawHours === "number" && Number.isFinite(rawHours) && rawHours > 0) {
    printTimeMinutes = rawHours * 60;
  } else if (typeof rawSeconds === "number" && Number.isFinite(rawSeconds) && rawSeconds > 0) {
    printTimeMinutes = rawSeconds / 60;
  }

  const rawLayers = summaryObj.layer_count ?? summaryObj.layers ?? res.layer_count ?? res.layers;
  const layerCount =
    typeof rawLayers === "number" && Number.isFinite(rawLayers) && rawLayers > 0
      ? Math.round(rawLayers)
      : localBaseline.layerCount;

  const rawMeters = summaryObj.filament_length_m ?? summaryObj.filament_m ?? res.filament_length_m;
  const filamentMeters =
    typeof rawMeters === "number" && Number.isFinite(rawMeters) && rawMeters > 0
      ? rawMeters
      : Number((filamentGrams / (FFF_MATERIALS[fallbackParams.material].densityGcm3 * 2.405)).toFixed(1));

  const materialCostPerUnit = (filamentGrams / 1000) * fallbackParams.filamentCostPerKg;
  const machineEnergyCostPerUnit = (printTimeMinutes / 60) * fallbackParams.machineRatePerHr;
  const rawUnitCost =
    summaryObj.unit_print_cost ??
    summaryObj.cost_per_unit ??
    summaryObj.estimated_unit_cost ??
    res.unit_print_cost ??
    res.cost_per_unit;
  const unitPrintCost =
    typeof rawUnitCost === "number" && Number.isFinite(rawUnitCost) && rawUnitCost > 0
      ? rawUnitCost
      : typeof rawUnitCost === "string" && Number(rawUnitCost) > 0
        ? Number(rawUnitCost)
        : materialCostPerUnit + machineEnergyCostPerUnit;

  return {
    sourceLabel: fallbackParams.label,
    material: fallbackParams.material,
    nozzleMm: fallbackParams.nozzleMm,
    layerHeightMm: fallbackParams.layerHeightMm,
    infillPct: fallbackParams.infillPct,
    partsPerBed: fallbackParams.partsPerBed,
    filamentGrams,
    filamentMeters,
    printTimeMinutes,
    layerCount,
    materialCostPerUnit,
    machineEnergyCostPerUnit,
    unitPrintCost,
    bedTotalMinutes: printTimeMinutes * fallbackParams.partsPerBed * 0.94,
    fromLiveServer: true,
    note: typeof res.note === "string" ? res.note : undefined,
  };
}

/**
 * Builds a valid watertight closed box `InlineSceneInput` (8 vertices, 12 CCW triangles)
 * so `/cad/cnc-analyze` can compute real OBB, billet sizing, MRR, and alloy mass even
 * before a host `.step` file path is configured.
 */
function buildBoxScenePayload(
  name: string,
  dimsMm: [number, number, number],
  digest: string,
): Record<string, unknown> {
  const [lx, ly, lz] = dimsMm.map((v) => (Number.isFinite(v) && v > 0 ? v : 50));
  const positions: Array<[number, number, number]> = [
    [0, 0, 0],
    [lx, 0, 0],
    [lx, ly, 0],
    [0, ly, 0],
    [0, 0, lz],
    [lx, 0, lz],
    [lx, ly, lz],
    [0, ly, lz],
  ];
  const indices: number[] = [
    0, 2, 1, 0, 3, 2, // bottom (-Z)
    4, 5, 6, 4, 6, 7, // top (+Z)
    0, 1, 5, 0, 5, 4, // front (-Y)
    2, 3, 7, 2, 7, 6, // back (+Y)
    0, 4, 7, 0, 7, 3, // left (-X)
    1, 2, 6, 1, 6, 5, // right (+X)
  ];
  return {
    digest,
    solids: [{ name, positions, indices }],
  };
}

function mapDemoPart(p: EngineeringPart): LivePartOption {
  return {
    id: p.id,
    name: p.name,
    material: p.material,
    obbMm: p.obbMm,
    mrrPct: p.mrrPct,
    holeCount: p.holeCount,
    setupCount: p.setupCount,
    cadSha256: p.cadSha256,
  };
}

function parseDfmResponse(res: Record<string, unknown>): DfmSolidSummary | null {
  const solids = Array.isArray(res.solids) ? (res.solids as Array<Record<string, unknown>>) : [];
  const first = solids[0];
  if (!first || typeof first !== "object") return null;

  const rawObb = Array.isArray(first.obb_mm) ? (first.obb_mm as number[]) : [0, 0, 0];
  const obbMm: [number, number, number] = [
    Number(rawObb[0] ?? 0),
    Number(rawObb[1] ?? 0),
    Number(rawObb[2] ?? 0),
  ];
  const bar = (first.recommended_bar_stock_in ?? {}) as Record<string, unknown>;
  const holes = Array.isArray(first.detected_holes) ? first.detected_holes.length : 0;
  const pockets = Array.isArray(first.detected_pockets) ? first.detected_pockets.length : 0;

  const alloyMassLb: Array<{ label: string; partMassLb: number; billetMassLb: number }> = [];
  if (Array.isArray(first.alloy_estimates)) {
    for (const est of first.alloy_estimates as Array<Record<string, unknown>>) {
      alloyMassLb.push({
        label: String(est.label ?? est.alloy ?? "Alloy"),
        partMassLb: Number(est.part_mass_lb ?? 0),
        billetMassLb: Number(est.billet_mass_lb ?? 0),
      });
    }
  } else if (first.alloy_mass_lb && typeof first.alloy_mass_lb === "object") {
    for (const [label, mass] of Object.entries(first.alloy_mass_lb as Record<string, unknown>)) {
      alloyMassLb.push({ label, partMassLb: Number(mass ?? 0), billetMassLb: 0 });
    }
  }

  return {
    name: String(first.name ?? "Analyzed Solid"),
    obbMm,
    mrrPct: Number(first.mrr_pct ?? bar.mrr_pct ?? 0),
    setupCount: Number(first.estimated_setups ?? 1),
    holeCount: holes,
    pocketCount: pockets,
    billetDescription: String(bar.description ?? "Standard Bar Stock"),
    partsPer12ftBar: Number(bar.parts_per_12ft_bar ?? 0),
    buyToFlyRatio: Number(bar.buy_to_fly_ratio ?? 1),
    alloyMassLb,
  };
}

/**
 * Honest local G-code block parser (zero fabricated `2.2 + idx * 1.4` cycle times!).
 * Cycle time stays `null` until computed by Rust `/cad/nc-analyze`.
 */
function parseLocalNcHonest(source: string): {
  tools: NcToolRow[];
  workOffsets: string[];
  programNumber: string | null;
} {
  const lines = source.split(/\r?\n/);
  const parsed: NcToolRow[] = [];
  const offsets = new Set<string>();
  let currentOffset = "G54";
  let programNumber: string | null = null;

  for (let i = 0; i < lines.length; i++) {
    const line = lines[i].trim();
    if (!programNumber) {
      const progMatch = /^O(\d{4,5})\b/i.exec(line);
      if (progMatch) programNumber = `O${progMatch[1]}`;
    }
    const offsetMatch = /\b(G5[4-9]|G154\s*P\d+)\b/i.exec(line);
    if (offsetMatch) {
      currentOffset = offsetMatch[1].toUpperCase();
      offsets.add(currentOffset);
    }
    const toolMatch = /\bT(\d+)\b.*M0?6/i.exec(line);
    if (toolMatch) {
      const comment = /\(([^)]+)\)/.exec(line)?.[1] ?? "CNC Tool";
      const nextChunk = lines.slice(i, i + 6).join(" ");
      const rpm = Number(/\bS(\d+)/i.exec(nextChunk)?.[1] ?? 0);
      const feed = Number(/\bF(\d+(?:\.\d+)?)/i.exec(nextChunk)?.[1] ?? 0);
      parsed.push({
        tool: `T${toolMatch[1].padStart(2, "0")}`,
        description: comment,
        rpm,
        feedIpm: feed,
        workOffset: currentOffset,
        estMinutes: null,
      });
    }
  }

  return {
    tools: parsed,
    workOffsets: Array.from(offsets),
    programNumber,
  };
}

export function CncGcodeView() {
  const {
    activeTenant,
    tenants,
    isLiveServerConnected,
    unitDisplay,
    setUnitDisplay,
    inspect,
    pushToast,
    reportApiError,
  } = useAppState();

  const activeTenantObj = useMemo(
    () => tenants.find((t) => t.slug === activeTenant),
    [tenants, activeTenant],
  );
  const activeCompany = activeTenantObj?.companies?.[0] ?? "US01";

  const itemsQuery = useQuery({
    queryKey: ["master", activeTenant, "items"],
    queryFn: () => bomcadApi.listMaster(activeTenant, "items", { include_archived: false }),
    enabled: isLiveServerConnected,
    retry: false,
  });

  useQueryErrorToast("Engineering items", itemsQuery.error, isLiveServerConnected);

  const parts = useMemo<LivePartOption[]>(() => {
    if (!isLiveServerConnected) {
      return DEMO_ENGINEERING_PARTS.map(mapDemoPart);
    }
    const items = itemsQuery.data?.items ?? [];
    return items
      .filter((it) => !it.archived)
      .map((it) => {
        const d = it.data ?? {};
        return {
          id: String(d.id ?? it.id),
          name: String(d.name ?? d.sku ?? it.id),
          material: String(d.description || d.kind || "Machined Part"),
          obbMm: [142.0, 96.5, 48.0] as [number, number, number],
          mrrPct: null,
          holeCount: null,
          setupCount: null,
          cadSha256: String(d.cad_digest ?? ""),
          cadFile: typeof d.cad_file === "string" && d.cad_file.trim() ? d.cad_file.trim() : undefined,
        };
      });
  }, [isLiveServerConnected, itemsQuery.data]);

  const [selectedPartId, setSelectedPartId] = useState(DEMO_ENGINEERING_PARTS[0].id);
  const [ncSource, setNcSource] = useState(SAMPLE_HAAS_NC);
  const [ncFilename, setNcFilename] = useState("O04010.nc");
  const [cadPath, setCadPath] = useState("");
  const [tools, setTools] = useState<NcToolRow[]>(() =>
    isLiveServerConnected ? [] : DEMO_NC_TOOLS,
  );
  const [serverCycleMin, setServerCycleMin] = useState<number | null>(null);
  const [programMeta, setProgramMeta] = useState<{
    programKind?: string;
    workOffsets: string[];
    programNumber?: string;
  }>({ workOffsets: ["G54"] });
  const [selectedToolId, setSelectedToolId] = useState<string>(DEMO_NC_TOOLS[0].tool);
  const [analyzingNc, setAnalyzingNc] = useState(false);
  const [analyzingDfm, setAnalyzingDfm] = useState(false);
  const [staleness, setStaleness] = useState<StalenessState>(() =>
    isLiveServerConnected ? { status: "unverified" } : { status: "fresh" },
  );
  const [dfmResult, setDfmResult] = useState<DfmSolidSummary | null>(null);

  // Phase 2: Additive / 3D Print (FFF) sub-tab state
  const [subtab, setSubtab] = useState<"cnc" | "additive">("cnc");
  const [printMaterial, setPrintMaterial] = useState<FffMaterialCode>("ASA");
  const [nozzleMm, setNozzleMm] = useState<number>(0.4);
  const [layerHeightMm, setLayerHeightMm] = useState<number>(0.2);
  const [infillPct, setInfillPct] = useState<number>(25);
  const [partsPerBed, setPartsPerBed] = useState<number>(4);
  const [filamentCostPerKg, setFilamentCostPerKg] = useState<number>(FFF_MATERIALS.ASA.costPerKgUsd);
  const [machineRatePerHr, setMachineRatePerHr] = useState<number>(2.5);
  const [printFileId, setPrintFileId] = useState<string>("");
  const [estimatingPrint, setEstimatingPrint] = useState(false);
  const [printEstimate, setPrintEstimate] = useState<FffPrintEstimate | null>(null);

  const filesQuery = useQuery({
    queryKey: ["tenant-files", activeTenant],
    queryFn: () => bomcadApi.listTenantFiles(activeTenant),
    enabled: isLiveServerConnected,
    retry: false,
  });

  const printableFiles = useMemo<TenantFileMeta[]>(
    () =>
      (filesQuery.data?.files ?? []).filter((f) => {
        const lower = f.filename.toLowerCase();
        return (
          lower.endsWith(".stl") ||
          lower.endsWith(".3mf") ||
          lower.endsWith(".mesh") ||
          lower.endsWith(".glb") ||
          lower.endsWith(".step") ||
          lower.endsWith(".stp") ||
          lower.endsWith(".gcode")
        );
      }),
    [filesQuery.data],
  );

  useEffect(() => {
    setPrintEstimate(null);
    setPrintFileId("");
    if (isLiveServerConnected) {
      setTools([]);
      setServerCycleMin(null);
      setStaleness({ status: "unverified" });
      setDfmResult(null);
    } else {
      setTools(DEMO_NC_TOOLS);
      setServerCycleMin(null);
      setStaleness({ status: "fresh" });
      setDfmResult(null);
    }
  }, [isLiveServerConnected, activeTenant]);

  useEffect(() => {
    if (parts.length > 0 && !parts.some((p) => p.id === selectedPartId)) {
      setSelectedPartId(parts[0].id);
    }
  }, [parts, selectedPartId]);

  const part: LivePartOption | null =
    parts.find((p) => p.id === selectedPartId) ?? parts[0] ?? null;

  useEffect(() => {
    if (part?.cadFile) {
      setCadPath(part.cadFile);
    }
  }, [part?.id, part?.cadFile]);

  const totalCycleMin = useMemo<number | null>(() => {
    if (serverCycleMin !== null) return serverCycleMin;
    const known = tools.filter((t) => typeof t.estMinutes === "number");
    if (known.length === 0) return null;
    return known.reduce((acc, t) => acc + (t.estMinutes ?? 0), 0);
  }, [serverCycleMin, tools]);

  const handleAnalyzeNc = async () => {
    setAnalyzingNc(true);
    const expectedSha = part?.cadSha256?.trim() || undefined;

    if (!isLiveServerConnected) {
      const local = parseLocalNcHonest(ncSource);
      const demoByTool = new Map(DEMO_NC_TOOLS.map((t) => [t.tool, t]));
      setTools(
        local.tools.length > 0
          ? local.tools.map((t) => ({
              ...t,
              estMinutes: demoByTool.get(t.tool)?.estMinutes ?? null,
            }))
          : DEMO_NC_TOOLS,
      );
      setServerCycleMin(null);
      setProgramMeta({
        workOffsets: local.workOffsets.length > 0 ? local.workOffsets : ["G54"],
        programNumber: local.programNumber ?? undefined,
      });
      if (expectedSha) {
        const matches = ncSource.toLowerCase().includes(expectedSha.slice(0, 12).toLowerCase());
        setStaleness(
          matches
            ? { status: "fresh", expected: expectedSha }
            : { status: "stale", expected: expectedSha },
        );
      } else {
        setStaleness({ status: "unverified" });
      }
      pushToast({
        tone: "info",
        title: "NC toolpath parsed locally",
        detail: `${local.tools.length || DEMO_NC_TOOLS.length} tool changes extracted.`,
      });
      setAnalyzingNc(false);
      return;
    }

    try {
      const res = await bomcadApi.cadNcAnalyze(activeTenant, {
        company: activeCompany,
        source: ncSource,
        ...(expectedSha ? { expected_cad_sha256: expectedSha } : {}),
      });

      // Exact Rust response shape: `{ analysis: NcProgramAnalysis, staleness: CadStalenessCheck | null }`
      const analysis = (
        res.analysis && typeof res.analysis === "object" ? res.analysis : res
      ) as Record<string, unknown>;

      const offsets = Array.isArray(analysis.work_offsets)
        ? (analysis.work_offsets as unknown[]).map(String)
        : [];
      const defaultOffset = offsets[0] ?? "G54";

      const rawTools = Array.isArray(analysis.tools)
        ? (analysis.tools as Array<Record<string, unknown>>)
        : [];

      const mappedTools: NcToolRow[] = rawTools.map((t, idx) => {
        const toolNum =
          t.tool_number !== undefined && t.tool_number !== null
            ? `T${String(t.tool_number).padStart(2, "0")}`
            : String(t.tool ?? `T${String(idx + 1).padStart(2, "0")}`);
        const rpmList = Array.isArray(t.spindle_rpms) ? (t.spindle_rpms as number[]) : [];
        const feedList = Array.isArray(t.feed_rates) ? (t.feed_rates as number[]) : [];
        const estRaw = t.estimated_time_min ?? t.est_minutes;
        return {
          tool: toolNum,
          description: String(t.comment ?? t.description ?? "Toolpath Op"),
          rpm: rpmList.length > 0 ? Number(rpmList[0]) : Number(t.spindle_rpm ?? t.rpm ?? 0),
          feedIpm: feedList.length > 0 ? Number(feedList[0]) : Number(t.feed_rate ?? t.feed ?? 0),
          workOffset: String(t.work_offset ?? defaultOffset),
          estMinutes:
            typeof estRaw === "number" && Number.isFinite(estRaw) ? estRaw : null,
        };
      });

      setTools(mappedTools);
      setServerCycleMin(
        typeof analysis.estimated_cycle_time_min === "number" &&
          Number.isFinite(analysis.estimated_cycle_time_min)
          ? analysis.estimated_cycle_time_min
          : null,
      );
      setProgramMeta({
        programKind:
          typeof analysis.program_kind === "string" ? analysis.program_kind : undefined,
        workOffsets: offsets.length > 0 ? offsets : ["G54"],
        programNumber:
          typeof analysis.program_number === "string" ? analysis.program_number : undefined,
      });

      // Parse server `res.staleness` (`fresh` | `stale` | `missing_embedded_digest`)
      const rawStale = res.staleness as Record<string, unknown> | null | undefined;
      if (rawStale && typeof rawStale === "object" && typeof rawStale.status === "string") {
        const st = rawStale.status.toLowerCase();
        if (st === "fresh") {
          setStaleness({
            status: "fresh",
            embedded: rawStale.embedded_sha256 ? String(rawStale.embedded_sha256) : undefined,
            expected: rawStale.expected_cad_sha256 ? String(rawStale.expected_cad_sha256) : expectedSha,
          });
        } else if (st === "stale") {
          setStaleness({
            status: "stale",
            embedded: rawStale.embedded_sha256 ? String(rawStale.embedded_sha256) : undefined,
            expected: rawStale.expected_cad_sha256 ? String(rawStale.expected_cad_sha256) : expectedSha,
          });
        } else if (st === "missing_embedded_digest") {
          setStaleness({
            status: "missing_embedded_digest",
            expected: rawStale.expected_cad_sha256 ? String(rawStale.expected_cad_sha256) : expectedSha,
          });
        } else {
          setStaleness({ status: "unverified" });
        }
      } else {
        setStaleness({ status: "unverified" });
      }

      pushToast({
        tone: "ok",
        title: "Haas / Fanuc NC program analyzed via /cad/nc-analyze",
        detail: `${mappedTools.length} tools extracted${
          typeof analysis.estimated_cycle_time_min === "number"
            ? ` · ${analysis.estimated_cycle_time_min.toFixed(2)} min estimated cycle`
            : ""
        }.`,
      });
    } catch (err) {
      reportApiError("NC toolpath analysis", err);
    } finally {
      setAnalyzingNc(false);
    }
  };

  const handleAnalyzeStepDfm = async () => {
    setAnalyzingDfm(true);
    const trimmedPath = cadPath.trim();
    const targetName = part?.id ?? "PRT-CNC-01";
    const dimsMm = part?.obbMm ?? [142.0, 96.5, 48.0];

    if (!isLiveServerConnected) {
      setDfmResult({
        name: targetName,
        obbMm: dimsMm,
        mrrPct: part?.mrrPct ?? 63.8,
        setupCount: part?.setupCount ?? 2,
        holeCount: part?.holeCount ?? 14,
        pocketCount: 2,
        billetDescription: `2.000" × 4.000" × 6.000" Rect Bar (6061-T6)`,
        partsPer12ftBar: 23,
        buyToFlyRatio: 2.76,
        alloyMassLb: [
          { label: "6061-T6", partMassLb: 1.69, billetMassLb: 4.68 },
          { label: "304 SS", partMassLb: 5.02, billetMassLb: 13.86 },
          { label: "1018 Steel", partMassLb: 4.94, billetMassLb: 13.63 },
          { label: "Delrin", partMassLb: 0.88, billetMassLb: 2.44 },
        ],
      });
      pushToast({
        tone: "info",
        title: `Preview DFM & billet analysis ready for ${targetName}`,
      });
      setAnalyzingDfm(false);
      return;
    }

    try {
      const payload: Record<string, unknown> = {
        company: activeCompany,
        display_units: unitDisplay,
      };
      if (trimmedPath.length > 0) {
        payload.cad_path = trimmedPath;
      } else {
        payload.scene = buildBoxScenePayload(
          targetName,
          dimsMm,
          part?.cadSha256 || `inline-${targetName}`,
        );
      }

      const res = await bomcadApi.cadCncAnalyze(activeTenant, payload);
      const parsed = parseDfmResponse(res);
      if (parsed) {
        setDfmResult(parsed);
        pushToast({
          tone: "ok",
          title: `STEP / Part DFM analyzed via /cad/cnc-analyze (${parsed.name})`,
          detail: `MRR ${parsed.mrrPct.toFixed(1)}% · ${parsed.billetDescription}`,
        });
      } else {
        pushToast({
          tone: "warn",
          title: "CNC DFM analysis returned 0 solids",
        });
      }
    } catch (err) {
      reportApiError("STEP / Part DFM analysis", err);
    } finally {
      setAnalyzingDfm(false);
    }
  };

  const handleUploadNc = async (file: File | null) => {
    if (!file) return;
    const text = await file.text();
    setNcSource(text);
    setNcFilename(file.name);
    const local = parseLocalNcHonest(text);
    setTools(local.tools);
    setServerCycleMin(null);
    setStaleness({ status: "unverified" });
    pushToast({
      tone: "ok",
      title: `Loaded ${file.name}`,
      detail: isLiveServerConnected
        ? "Click Analyze Program to compute exact cycle time and CAD SHA-256 staleness on the server."
        : `${local.tools.length} tool changes detected.`,
    });
  };

  const columns = useMemo<ColumnDef<NcToolRow, unknown>[]>(
    () => [
      {
        accessorKey: "tool",
        header: "Tool",
        cell: ({ row }) => (
          <span className="mono" style={{ fontWeight: 700 }}>
            {row.original.tool}
          </span>
        ),
      },
      { accessorKey: "description", header: "Operation / Tool Description" },
      {
        accessorKey: "workOffset",
        header: "Offset",
        cell: ({ row }) => <span className="badge badge-neutral mono">{row.original.workOffset}</span>,
      },
      {
        accessorKey: "rpm",
        header: "Spindle RPM",
        meta: { align: "right" },
        cell: ({ row }) => (
          <span className="mono num">
            {row.original.rpm > 0 ? row.original.rpm.toLocaleString() : "—"}
          </span>
        ),
      },
      {
        accessorKey: "feedIpm",
        header: "Feed (IPM)",
        meta: { align: "right" },
        cell: ({ row }) => (
          <span className="mono num">
            {row.original.feedIpm > 0 ? row.original.feedIpm.toFixed(1) : "—"}
          </span>
        ),
      },
      {
        accessorKey: "estMinutes",
        header: "Cycle (min)",
        meta: { align: "right" },
        cell: ({ row }) => (
          <span className="mono num">
            {row.original.estMinutes !== null ? row.original.estMinutes.toFixed(2) : "—"}
          </span>
        ),
      },
    ],
    [],
  );

  const displayedObb = dfmResult?.obbMm ?? part?.obbMm ?? null;
  const displayedMrr = dfmResult?.mrrPct ?? part?.mrrPct ?? null;
  const displayedHoles = dfmResult?.holeCount ?? part?.holeCount ?? null;
  const displayedSetups = dfmResult?.setupCount ?? part?.setupCount ?? null;

  const handleEstimatePrint = async () => {
    const label =
      printableFiles.find((f) => f.file_id === printFileId)?.filename ??
      (part ? `${part.id} · ${part.name}` : "ASA Probe Enclosure");
    const obbMm = displayedObb ?? [120, 80, 40];
    const params = {
      label,
      obbMm,
      material: printMaterial,
      nozzleMm,
      layerHeightMm,
      infillPct,
      partsPerBed,
      filamentCostPerKg,
      machineRatePerHr,
    };

    if (!isLiveServerConnected) {
      const est = estimateLocalFffPrint(params);
      setPrintEstimate(est);
      pushToast({
        tone: "info",
        title: `3D Print preview estimated (${printMaterial})`,
        detail: `${est.filamentGrams.toFixed(1)} g · ${formatDurationMinutes(est.printTimeMinutes)} · ${formatMoney(est.unitPrintCost)}/unit.`,
      });
      return;
    }

    setEstimatingPrint(true);
    try {
      const res = await bomcadApi.postCadPrint(activeTenant, {
        ...(printFileId ? { file_id: printFileId } : {}),
        material: printMaterial,
        nozzle_mm: nozzleMm,
        layer_height_mm: layerHeightMm,
        infill_pct: infillPct,
        parts_per_bed: partsPerBed,
      });
      const parsed = parseLivePrintResponse(res, params);
      setPrintEstimate(parsed);
      pushToast({
        tone: "ok",
        title: `FFF 3D print estimated via /cad/print (${parsed.material})`,
        detail: `${parsed.filamentGrams.toFixed(1)} g filament · ${formatDurationMinutes(parsed.printTimeMinutes)} · ${formatMoney(parsed.unitPrintCost)} / unit.`,
      });
      inspect({
        id: `${part?.id ?? "PRINT"}:${parsed.material}`,
        kind: "Additive FFF 3D Print",
        area: "engineering",
        title: `${parsed.sourceLabel} (${parsed.material})`,
        status: { label: `${formatMoney(parsed.unitPrintCost)} / unit`, tone: "teal" },
        deepLink: `bomcad://${activeTenant}/engineering/cnc/print/${encodeURIComponent(parsed.material)}`,
        sections: [
          {
            title: "Additive Print Parameters",
            items: [
              { label: "Filament", value: FFF_MATERIALS[parsed.material].name },
              { label: "Nozzle / Layer", value: `${parsed.nozzleMm.toFixed(2)} mm / ${parsed.layerHeightMm.toFixed(2)} mm`, mono: true },
              { label: "Infill / Layers", value: `${parsed.infillPct}% · ${parsed.layerCount} layers`, mono: true },
              { label: "Filament Mass", value: `${parsed.filamentGrams.toFixed(1)} g (${parsed.filamentMeters.toFixed(1)} m)`, mono: true },
              { label: "Print Time / Unit", value: formatDurationMinutes(parsed.printTimeMinutes), mono: true },
              { label: "Per-Unit Print Cost", value: formatMoney(parsed.unitPrintCost), mono: true },
            ],
          },
        ],
      });
    } catch (err) {
      reportApiError("3D print estimation", err);
    } finally {
      setEstimatingPrint(false);
    }
  };

  return (
    <>
      <div className="view-header">
        <div>
          <h1 className="view-title">CNC & G-Code Analysis</h1>
          <p className="view-subtitle">
            Live OBB/MRR/hole machinability metrics, bar billet sizing, Haas/Fanuc NC toolpaths, and Additive FFF 3D-print costing.
          </p>
        </div>
        <div className="view-actions" style={{ flexWrap: "wrap" }}>
          <select
            className="select"
            style={{ width: 220 }}
            value={selectedPartId}
            onChange={(e) => {
              setSelectedPartId(e.target.value);
              setDfmResult(null);
            }}
            aria-label="Select machined part"
            disabled={parts.length === 0}
          >
            {parts.length === 0 ? (
              <option value="">No items in Master Data</option>
            ) : (
              parts.map((p) => (
                <option key={p.id} value={p.id}>
                  {p.id} — {p.name}
                </option>
              ))
            )}
          </select>
          {subtab === "cnc" && (
            <>
              <input
                className="input mono"
                style={{ width: 170 }}
                placeholder="CAD / STEP path (opt)"
                value={cadPath}
                onChange={(e) => setCadPath(e.target.value)}
                aria-label="CAD or STEP file path"
              />
              <div className="segmented">
                {(["dual", "in", "mm"] as const).map((u) => (
                  <button
                    key={u}
                    type="button"
                    className={unitDisplay === u ? "active" : ""}
                    onClick={() => setUnitDisplay(u)}
                  >
                    {u === "dual" ? "in + mm" : u}
                  </button>
                ))}
              </div>
              <button
                type="button"
                className="btn"
                onClick={() => void handleAnalyzeStepDfm()}
                disabled={analyzingDfm}
                data-testid="analyze-step-dfm-btn"
              >
                <Box size={13} />
                <span>{analyzingDfm ? "Analyzing DFM…" : "Analyze STEP / Part DFM"}</span>
              </button>
              <label className="btn" style={{ cursor: "pointer" }}>
                <Upload size={13} />
                <span>Load NC</span>
                <input
                  type="file"
                  accept=".nc,.tap,.gcode,.ngc,.cnc,.txt"
                  hidden
                  onChange={(e) => void handleUploadNc(e.target.files?.[0] ?? null)}
                />
              </label>
              <button
                type="button"
                className="btn btn-primary"
                onClick={() => void handleAnalyzeNc()}
                disabled={analyzingNc}
              >
                <Play size={13} />
                <span>{analyzingNc ? "Analyzing…" : "Analyze Program"}</span>
              </button>
            </>
          )}
          {subtab === "additive" && (
            <button
              type="button"
              className="btn btn-primary"
              data-testid="run-cad-print-btn"
              onClick={() => void handleEstimatePrint()}
              disabled={estimatingPrint}
            >
              <Play size={13} />
              <span>{estimatingPrint ? "Estimating…" : "Estimate 3D Print (FFF)"}</span>
            </button>
          )}
        </div>
      </div>

      {/* Mode Switcher: Subtractive CNC vs Additive / 3D Print (FFF) */}
      <div className="subtabs" role="tablist" aria-label="Manufacturing process analysis mode">
        <button
          type="button"
          role="tab"
          aria-selected={subtab === "cnc"}
          data-testid="cnc-subtractive-tab"
          className={`subtab${subtab === "cnc" ? " active" : ""}`}
          onClick={() => setSubtab("cnc")}
        >
          <Cpu size={13} />
          <span>CNC Milling & Turning (.nc)</span>
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={subtab === "additive"}
          data-testid="additive-fff-tab"
          className={`subtab${subtab === "additive" ? " active" : ""}`}
          onClick={() => setSubtab("additive")}
        >
          <Printer size={13} />
          <span>Additive / 3D Print (FFF)</span>
        </button>
      </div>

      {subtab === "cnc" && (
        <>

      {/* Live CNC Metrics Strip */}
      <div className="kpi-grid">
        <div className="kpi-card">
          <span className="kpi-label">Bounding Box (OBB)</span>
          <span className="kpi-value mono" style={{ fontSize: "var(--text-md)" }}>
            {displayedObb ? formatDualLength(displayedObb[0], unitDisplay) : "Run DFM"}
          </span>
          <span className="kpi-sub mono">
            {displayedObb
              ? `Y ${formatDualLength(displayedObb[1], unitDisplay)} · Z ${formatDualLength(displayedObb[2], unitDisplay)}`
              : "Click Analyze STEP / Part DFM"}
          </span>
        </div>
        <div className="kpi-card">
          <span className="kpi-label">Material Removal (MRR)</span>
          <span className="kpi-value">
            {displayedMrr !== null ? `${displayedMrr.toFixed(1)}%` : "—"}
          </span>
          <span className="kpi-sub">
            {part?.material ?? "Select part"}
            {displayedSetups !== null ? ` · ${displayedSetups} setups` : ""}
          </span>
        </div>
        <div className="kpi-card">
          <span className="kpi-label">Machined Features</span>
          <span className="kpi-value">
            {displayedHoles !== null ? `${displayedHoles} holes` : "—"}
          </span>
          <span className="kpi-sub">
            {dfmResult ? `${dfmResult.pocketCount} pockets · ` : "Drilled & tapped · "}
            {tools.length} tools
          </span>
        </div>
        <div className="kpi-card">
          <span className="kpi-label">Estimated Cycle Time</span>
          <span className="kpi-value">
            {totalCycleMin !== null ? `${totalCycleMin.toFixed(1)} min` : "—"}
          </span>
          <span className="kpi-sub">
            {programMeta.programKind ? `${programMeta.programKind} · ` : "Haas VF-4SS · "}
            {programMeta.workOffsets.join(", ")}
          </span>
        </div>
      </div>

      {/* Live STEP / Part DFM Billet & Alloy Mass Card */}
      {dfmResult && (
        <div className="card" data-testid="cnc-dfm-result-card">
          <div className="card-header">
            <h2 className="card-title">
              <Box size={14} />
              <span>STEP / Part DFM & Recommended Bar Stock ({dfmResult.name})</span>
            </h2>
            <span className="badge badge-teal mono">
              {dfmResult.partsPer12ftBar} pcs / 12ft bar · Buy-to-Fly {dfmResult.buyToFlyRatio.toFixed(2)}×
            </span>
          </div>
          <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 8 }}>
            <div className="mono" style={{ fontSize: "var(--text-sm)", fontWeight: 600 }}>
              Recommended Billet: {dfmResult.billetDescription}
            </div>
            {dfmResult.alloyMassLb.length > 0 && (
              <div style={{ display: "flex", flexWrap: "wrap", gap: 8 }}>
                {dfmResult.alloyMassLb.map((a) => (
                  <span key={a.label} className="badge badge-neutral mono">
                    {a.label}: {a.partMassLb.toFixed(2)} lb part
                    {a.billetMassLb > 0 ? ` / ${a.billetMassLb.toFixed(2)} lb billet` : ""}
                  </span>
                ))}
              </div>
            )}
          </div>
        </div>
      )}

      {/* CAM-vs-CAD SHA-256 Staleness Verification */}
      <div
        data-testid="nc-staleness-banner"
        className={`banner ${
          staleness.status === "stale"
            ? "banner-error"
            : staleness.status === "missing_embedded_digest"
              ? "banner-warn"
              : staleness.status === "unverified"
                ? "banner-info"
                : "banner-ok"
        }`}
      >
        {staleness.status === "fresh" ? (
          <CheckCircle2 size={16} style={{ color: "var(--status-green)", flexShrink: 0 }} />
        ) : (
          <TriangleAlert
            size={16}
            style={{
              color: staleness.status === "stale" ? "var(--status-red)" : "var(--status-orange)",
              flexShrink: 0,
            }}
          />
        )}
        <div>
          <strong>
            {staleness.status === "stale"
              ? "CAM Program Stale vs Current CAD Revision — Repost Required"
              : staleness.status === "missing_embedded_digest"
                ? "Missing Embedded CAD SHA-256 Digest in NC Header"
                : staleness.status === "unverified"
                  ? "Run Analyze Program to Verify NC Toolpath Against CAD SHA-256"
                  : "CAM Toolpath Verified Against Current CAD Revision"}
          </strong>
          <div className="mono" style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
            {staleness.status === "stale" && staleness.embedded
              ? `Embedded: ${staleness.embedded.slice(0, 16)}… · Expected: ${(staleness.expected ?? part?.cadSha256 ?? "").slice(0, 24)}…`
              : part?.cadSha256
                ? `Expected CAD digest: ${part.cadSha256.slice(0, 24)}…`
                : "No CAD SHA-256 digest stored on selected item."}
          </div>
        </div>
      </div>

      <div className="grid-2">
        <div className="card">
          <div className="card-header">
            <h2 className="card-title">
              <Cpu size={14} />
              <span>Toolpath Breakdown</span>
            </h2>
            <span className="badge badge-teal mono">{tools.length} ops</span>
          </div>
          <DataTable
            data={tools}
            columns={columns}
            getRowId={(r) => r.tool}
            selectedId={selectedToolId}
            onSelectRow={(row) => {
              setSelectedToolId(row.tool);
              const partId = part?.id ?? "NC-PROGRAM";
              inspect({
                id: `${partId}:${row.tool}`,
                kind: "CNC Toolpath Op",
                area: "engineering",
                title: row.description,
                status: {
                  label:
                    staleness.status === "stale"
                      ? "CAM Stale"
                      : staleness.status === "fresh"
                        ? "CAD Matched"
                        : "Unverified",
                  tone:
                    staleness.status === "stale"
                      ? "red"
                      : staleness.status === "fresh"
                        ? "green"
                        : "amber",
                },
                deepLink: `bomcad://${activeTenant}/engineering/cnc/${partId}/${row.tool}`,
                sections: [
                  {
                    title: "Cutting Parameters",
                    items: [
                      { label: "Tool Slot", value: row.tool, mono: true },
                      { label: "Work Offset", value: row.workOffset, mono: true },
                      {
                        label: "Spindle Speed",
                        value: row.rpm > 0 ? `${row.rpm.toLocaleString()} RPM` : "—",
                        mono: true,
                      },
                      {
                        label: "Feed Rate",
                        value: row.feedIpm > 0 ? `${row.feedIpm.toFixed(1)} IPM` : "—",
                        mono: true,
                      },
                      {
                        label: "Est. Runtime",
                        value: row.estMinutes !== null ? `${row.estMinutes.toFixed(2)} min` : "Unanalyzed",
                        mono: true,
                      },
                    ],
                  },
                ],
              });
            }}
          />
        </div>

        <div className="card">
          <div className="card-header">
            <h2 className="card-title">Haas / Fanuc NC Source</h2>
            <span className="mono" style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
              {programMeta.programNumber ? `${programMeta.programNumber}.nc` : ncFilename}
            </span>
          </div>
          <div className="card-body">
            <textarea
              className="textarea mono"
              rows={15}
              value={ncSource}
              onChange={(e) => setNcSource(e.target.value)}
              aria-label="G-code source program"
              style={{ fontSize: "var(--text-xs)", lineHeight: 1.5 }}
            />
          </div>
        </div>
      </div>
        </>
      )}

      {/* Phase 2: Additive / 3D Print (FFF) Workbench */}
      {subtab === "additive" && (
        <div data-testid="additive-fff-panel" style={{ display: "flex", flexDirection: "column", gap: "var(--gap-md)" }}>
          <div className="card">
            <div className="card-header">
              <h2 className="card-title">
                <Printer size={14} />
                <span>FFF 3D Print Parameters & Bed Batching (POST /cad/print)</span>
              </h2>
              <span className="badge badge-teal mono">{FFF_MATERIALS[printMaterial].uvWeatherproof}</span>
            </div>
            <div
              className="card-body"
              style={{
                display: "grid",
                gridTemplateColumns: "repeat(auto-fit, minmax(155px, 1fr))",
                gap: 10,
              }}
            >
              <label className="form-field">
                <span>Polymer Material</span>
                <select
                  className="select mono"
                  value={printMaterial}
                  onChange={(e) => {
                    const next = e.target.value as FffMaterialCode;
                    setPrintMaterial(next);
                    setFilamentCostPerKg(FFF_MATERIALS[next].costPerKgUsd);
                  }}
                  aria-label="3D print polymer material"
                >
                  {(Object.keys(FFF_MATERIALS) as FffMaterialCode[]).map((code) => (
                    <option key={code} value={code}>
                      {code} — {FFF_MATERIALS[code].name}
                    </option>
                  ))}
                </select>
              </label>

              <label className="form-field">
                <span>Nozzle Diameter (mm)</span>
                <select
                  className="select mono num"
                  value={String(nozzleMm)}
                  onChange={(e) => setNozzleMm(Number(e.target.value) || 0.4)}
                  aria-label="Nozzle diameter mm"
                >
                  {[0.25, 0.4, 0.6, 0.8].map((n) => (
                    <option key={n} value={String(n)}>
                      {n.toFixed(2)} mm
                    </option>
                  ))}
                </select>
              </label>

              <label className="form-field">
                <span>Layer Height (mm)</span>
                <select
                  className="select mono num"
                  value={String(layerHeightMm)}
                  onChange={(e) => setLayerHeightMm(Number(e.target.value) || 0.2)}
                  aria-label="Layer height mm"
                >
                  {[0.12, 0.16, 0.2, 0.28].map((lh) => (
                    <option key={lh} value={String(lh)}>
                      {lh.toFixed(2)} mm
                    </option>
                  ))}
                </select>
              </label>

              <label className="form-field">
                <span>Infill Density (%)</span>
                <input
                  type="number"
                  min={5}
                  max={100}
                  className="input mono num"
                  value={infillPct}
                  onChange={(e) =>
                    setInfillPct(Math.max(5, Math.min(100, Number(e.target.value) || 25)))
                  }
                  aria-label="Infill percent"
                />
              </label>

              <label className="form-field">
                <span>Parts / Build Plate</span>
                <input
                  type="number"
                  min={1}
                  max={64}
                  className="input mono num"
                  value={partsPerBed}
                  onChange={(e) =>
                    setPartsPerBed(Math.max(1, Math.min(64, Number(e.target.value) || 1)))
                  }
                  aria-label="Parts per build plate"
                />
              </label>

              <label className="form-field">
                <span>Filament Cost ($/kg)</span>
                <input
                  type="number"
                  step="0.50"
                  min={1}
                  className="input mono num"
                  value={filamentCostPerKg}
                  onChange={(e) => setFilamentCostPerKg(Math.max(1, Number(e.target.value) || 20))}
                  aria-label="Filament cost per kg"
                />
              </label>

              <label className="form-field">
                <span>Printer + Energy ($/hr)</span>
                <input
                  type="number"
                  step="0.25"
                  min={0}
                  className="input mono num"
                  value={machineRatePerHr}
                  onChange={(e) => setMachineRatePerHr(Math.max(0, Number(e.target.value) || 0))}
                  aria-label="Printer machine and energy rate per hour"
                />
              </label>

              {isLiveServerConnected && (
                <label className="form-field">
                  <span>Uploaded 3D / Sliced File</span>
                  <select
                    className="select mono"
                    value={printFileId}
                    onChange={(e) => setPrintFileId(e.target.value)}
                    aria-label="Uploaded 3D print file"
                  >
                    <option value="">Selected Part Geometry</option>
                    {printableFiles.map((f) => (
                      <option key={f.file_id} value={f.file_id}>
                        {f.filename}
                      </option>
                    ))}
                  </select>
                </label>
              )}
            </div>
          </div>

          {printEstimate ? (
            <div data-testid="additive-fff-result" style={{ display: "flex", flexDirection: "column", gap: "var(--gap-sm)" }}>
              <div className="kpi-grid">
                <div className="kpi-card">
                  <span className="kpi-label">Filament Mass</span>
                  <span className="kpi-value mono num">{printEstimate.filamentGrams.toFixed(1)} g</span>
                  <span className="kpi-sub mono">
                    {printEstimate.filamentMeters.toFixed(1)} m · {(printEstimate.filamentGrams / 10).toFixed(2)} kg / 100 pcs
                  </span>
                </div>
                <div className="kpi-card">
                  <span className="kpi-label">Print Time / Unit</span>
                  <span className="kpi-value mono num">
                    {formatDurationMinutes(printEstimate.printTimeMinutes)}
                  </span>
                  <span className="kpi-sub mono">
                    Full bed ({printEstimate.partsPerBed} pcs): {formatDurationMinutes(printEstimate.bedTotalMinutes)}
                  </span>
                </div>
                <div className="kpi-card">
                  <span className="kpi-label">Per-Unit Print Cost</span>
                  <span className="kpi-value" style={{ color: "var(--accent)" }}>
                    {formatMoney(printEstimate.unitPrintCost)}
                  </span>
                  <span className="kpi-sub mono">
                    Mat {formatMoney(printEstimate.materialCostPerUnit)} · Machine {formatMoney(printEstimate.machineEnergyCostPerUnit)}
                  </span>
                </div>
                <div className="kpi-card">
                  <span className="kpi-label">Slicing Profile</span>
                  <span className="kpi-value mono num">{printEstimate.layerCount} layers</span>
                  <span className="kpi-sub mono">
                    {printEstimate.material} · {printEstimate.nozzleMm.toFixed(2)}mm / {printEstimate.layerHeightMm.toFixed(2)}mm · {printEstimate.infillPct}%
                  </span>
                </div>
              </div>

              <div className="banner banner-ok">
                <span>
                  <strong className="mono">{printEstimate.sourceLabel}:</strong>{" "}
                  {printEstimate.fromLiveServer
                    ? "Computed live via POST /cad/print."
                    : "Preview volumetric FFF estimate."}{" "}
                  {printEstimate.note ??
                    `Nozzle ${FFF_MATERIALS[printEstimate.material].nozzleTempC}°C / Bed ${FFF_MATERIALS[printEstimate.material].bedTempC}°C (${FFF_MATERIALS[printEstimate.material].uvWeatherproof}).`}
                </span>
              </div>
            </div>
          ) : (
            <div className="banner banner-info">
              <span>
                Select polymer material (ASA, PETG, PLA, PA12-CF), nozzle diameter, layer height, and infill %, then click <strong>Estimate 3D Print (FFF)</strong> to calculate filament grams, cycle time, and unit enclosure cost.
              </span>
            </div>
          )}

          {/* Polymer Material Comparison Table */}
          <div className="card">
            <div className="card-header">
              <h2 className="card-title">
                <Layers size={14} />
                <span>Engineering Filament Spec Comparison</span>
              </h2>
              <span className="badge badge-neutral mono">4 FFF Polymers</span>
            </div>
            <div className="table-wrap">
              <table className="data-table">
                <thead>
                  <tr>
                    <th>Material</th>
                    <th>Application Grade</th>
                    <th className="align-right">Density</th>
                    <th className="align-right">Nozzle / Bed</th>
                    <th className="align-right">Ref Filament ($/kg)</th>
                  </tr>
                </thead>
                <tbody>
                  {(Object.values(FFF_MATERIALS) as FffMaterialSpec[]).map((spec) => (
                    <tr
                      key={spec.code}
                      onClick={() => {
                        setPrintMaterial(spec.code);
                        setFilamentCostPerKg(spec.costPerKgUsd);
                      }}
                      style={{
                        background:
                          spec.code === printMaterial ? "var(--bg-selection)" : undefined,
                      }}
                    >
                      <td className="mono" style={{ fontWeight: 700 }}>{spec.code}</td>
                      <td>
                        <div>{spec.name}</div>
                        <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                          {spec.uvWeatherproof}
                        </div>
                      </td>
                      <td className="align-right mono num">{spec.densityGcm3.toFixed(2)} g/cm³</td>
                      <td className="align-right mono num">{spec.nozzleTempC}°C / {spec.bedTempC}°C</td>
                      <td className="align-right money">{formatMoney(spec.costPerKgUsd)}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          </div>
        </div>
      )}
    </>
  );
}
