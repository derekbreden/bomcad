import React, { useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Box, GitBranch, Layers, Plus, Save, ShieldAlert, Sliders, Trash2 } from "lucide-react";
import { apiRequest, bomcadApi } from "../../api/client";
import { DrawerModal } from "../../components/DrawerModal";
import { RowActionMenu } from "../../components/RowActionMenu";
import { parseDecimal, countOf } from "../../lib/format";
import { useCapabilities } from "../../state/AppStateContext";
import type { CustomConfiguratorFamilyDto, PlantRecord } from "../../types/domain";

export interface SalesCustomFamilyDrawerProps {
  open: boolean;
  onClose: () => void;
  tenant: string;
  company: string;
  isLiveServerConnected: boolean;
  showHanaTabs?: boolean;
  plants: Array<{ id: string; version: number; data: PlantRecord }>;
  onSavedFamily: (familyCode: string) => void;
  onToast: (toast: { tone: "ok" | "warn" | "error" | "info"; title: string; detail?: string }) => void;
  onError: (context: string, err: unknown) => void;
}

interface DraftCharRow {
  key: string;
  name: string;
  label: string;
  unit: string;
  kind: "enum" | "int_range" | "decimal_range" | "bool";
  enumList: string;
  min: string;
  max: string;
  step: string;
  defaultVal: string;
}

type CompatRuleKind = "forbid" | "require" | "price_delta" | "lead_time_delta_days";

interface DraftCompatRuleRow {
  key: string;
  kind: CompatRuleKind;
  whenChar: string;
  whenVal: string;
  thenChar: string;
  thenVal: string;
  deltaAmount: string;
  deltaDays: string;
  message: string;
}

interface DraftSuperBomRow {
  key: string;
  partId: string;
  description: string;
  qtyPer: string;
  unit: string;
  whenChar: string;
  whenVal: string;
}

interface DraftSuperRoutingRow {
  key: string;
  opSeq: string;
  operationName: string;
  workCenterId: string;
  setupMin: string;
  runMinPerUnit: string;
  whenChar: string;
  whenVal: string;
}

function normalizeCharCode(raw: string): string {
  return raw.trim().toLowerCase().replace(/[^a-z0-9_]/g, "_");
}

function coerceTypedCharValue(raw: string, kind: DraftCharRow["kind"] | undefined): string | number | boolean {
  const trimmed = raw.trim();
  if (kind === "bool") {
    return trimmed.toLowerCase() !== "false" && trimmed !== "0" && trimmed !== "";
  }
  if (kind === "int_range") {
    const n = Number.parseInt(trimmed, 10);
    return Number.isFinite(n) ? n : 0;
  }
  if (kind === "decimal_range") {
    const n = parseDecimal(trimmed);
    return String(n);
  }
  return trimmed;
}

function unwrapCharScalar(raw: unknown): string {
  if (raw === null || raw === undefined) return "";
  if (typeof raw === "string" || typeof raw === "number" || typeof raw === "boolean") {
    return String(raw);
  }
  if (typeof raw === "object" && "value" in (raw as Record<string, unknown>)) {
    return unwrapCharScalar((raw as Record<string, unknown>).value);
  }
  return "";
}

function extractPredicatePair(pred: unknown): { char: string; val: string } {
  if (!pred || typeof pred !== "object") return { char: "", val: "" };
  const p = pred as Record<string, unknown>;
  if (typeof p.characteristic === "string") {
    if ("value" in p) {
      return { char: p.characteristic, val: unwrapCharScalar(p.value) };
    }
    if (Array.isArray(p.values)) {
      return {
        char: p.characteristic,
        val: p.values.map(unwrapCharScalar).filter(Boolean).join(", "),
      };
    }
  }
  if (p.equals && typeof p.equals === "object") {
    return extractPredicatePair(p.equals);
  }
  if (p.in && typeof p.in === "object") {
    return extractPredicatePair(p.in);
  }
  if (Array.isArray(p.all) && p.all.length > 0) {
    return extractPredicatePair(p.all[0]);
  }
  const entries = Object.entries(p).filter(([k]) => !["kind", "type", "op"].includes(k));
  if (entries.length === 1 && typeof entries[0][1] !== "object") {
    return { char: entries[0][0], val: String(entries[0][1]) };
  }
  return { char: "", val: "" };
}

function extractQuantityFixed(expr: unknown, fallback: string): string {
  if (expr === null || expr === undefined) return fallback;
  if (typeof expr === "string" || typeof expr === "number") return String(expr);
  if (typeof expr === "object") {
    const o = expr as Record<string, unknown>;
    if (o.spec !== undefined && (typeof o.spec === "string" || typeof o.spec === "number")) {
      return String(o.spec);
    }
    if (o.fixed !== undefined) return String(o.fixed);
  }
  return fallback;
}

export function SalesCustomFamilyDrawer({
  open,
  onClose,
  tenant,
  company,
  isLiveServerConnected,
  showHanaTabs = false,
  plants,
  onSavedFamily,
  onToast,
  onError,
}: SalesCustomFamilyDrawerProps) {
  const caps = useCapabilities();
  const canManageCustomFamilies =
    !caps.is_agent && (caps.can_edit_engineering_master || caps.is_admin);
  const queryClient = useQueryClient();
  const defaultPlant = plants[0]?.data?.plant_id ?? plants[0]?.id ?? "MAIN";

  const customFamiliesQuery = useQuery({
    queryKey: ["configurator-custom-families", tenant, company],
    queryFn: () => bomcadApi.listCustomConfiguratorFamilies(tenant, company),
    enabled: open && isLiveServerConnected,
    retry: false,
  });

  const tenantFilesQuery = useQuery({
    queryKey: ["tenant-files-custom-family", tenant, company],
    queryFn: async () => {
      try {
        return await bomcadApi.listTenantFiles(tenant, { company });
      } catch {
        return { files: [] };
      }
    },
    enabled: open && isLiveServerConnected && canManageCustomFamilies,
    retry: false,
  });

  const existingCustom = useMemo(
    () => customFamiliesQuery.data?.families ?? [],
    [customFamiliesQuery.data],
  );

  const cadFileOptions = useMemo(() => {
    const files = tenantFilesQuery.data?.files ?? [];
    return files.filter((f) =>
      /\.(step|stp|stl|glb|gltf|obj|mesh|3mf|dxf|pdf)$/i.test(f.filename),
    );
  }, [tenantFilesQuery.data]);

  const [familyCode, setFamilyCode] = useState("CUST-ASSY-01");
  const [name, setName] = useState("Custom Configurable Bracket Assembly");
  const [description, setDescription] = useState("Shop-defined configurable family with option rules, BOM, and routing.");
  const [plant, setPlant] = useState(defaultPlant);
  const [revision, setRevision] = useState("A");
  const [currency, setCurrency] = useState("USD");
  const [basePrice, setBasePrice] = useState("250.00");
  const [cadFileId, setCadFileId] = useState("");
  const [chars, setChars] = useState<DraftCharRow[]>([
    {
      key: "c-1",
      name: "material",
      label: "Alloy / Material",
      unit: "",
      kind: "enum",
      enumList: "6061-T6, 304SS, 316L",
      min: "1",
      max: "10",
      step: "1",
      defaultVal: "6061-T6",
    },
    {
      key: "c-2",
      name: "length_mm",
      label: "Length",
      unit: "mm",
      kind: "int_range",
      enumList: "",
      min: "100",
      max: "400",
      step: "50",
      defaultVal: "200",
    },
    {
      key: "c-3",
      name: "anodized_finish",
      label: "Hard Anodize Finish",
      unit: "",
      kind: "bool",
      enumList: "",
      min: "0",
      max: "1",
      step: "1",
      defaultVal: "false",
    },
  ]);

  const [compatRules, setCompatRules] = useState<DraftCompatRuleRow[]>([
    {
      key: "r-1",
      kind: "forbid",
      whenChar: "material",
      whenVal: "316L",
      thenChar: "anodized_finish",
      thenVal: "true",
      deltaAmount: "",
      deltaDays: "",
      message: "Hard anodize applies to aluminum alloys only, not 316L stainless steel.",
    },
    {
      key: "r-2",
      kind: "price_delta",
      whenChar: "material",
      whenVal: "316L",
      thenChar: "",
      thenVal: "",
      deltaAmount: "140.00",
      deltaDays: "",
      message: "316L Stainless Material Upgrade",
    },
  ]);

  const [superBom, setSuperBom] = useState<DraftSuperBomRow[]>([]);
  const [superRouting, setSuperRouting] = useState<DraftSuperRoutingRow[]>([]);
  const [editingCode, setEditingCode] = useState<string | null>(null);
  const [deletingCode, setDeletingCode] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);

  const resetToNewFamily = () => {
    setEditingCode(null);
    setFamilyCode("CUST-ASSY-01");
    setName("Custom Configurable Bracket Assembly");
    setDescription("Shop-defined configurable family with option rules, BOM, and routing.");
    setPlant(defaultPlant);
    setRevision("A");
    setCurrency("USD");
    setBasePrice("250.00");
    setCadFileId("");
    setChars([
      {
        key: "c-1",
        name: "material",
        label: "Alloy / Material",
        unit: "",
        kind: "enum",
        enumList: "6061-T6, 304SS, 316L",
        min: "1",
        max: "10",
        step: "1",
        defaultVal: "6061-T6",
      },
      {
        key: "c-2",
        name: "length_mm",
        label: "Length",
        unit: "mm",
        kind: "int_range",
        enumList: "",
        min: "100",
        max: "400",
        step: "50",
        defaultVal: "200",
      },
      {
        key: "c-3",
        name: "anodized_finish",
        label: "Hard Anodize Finish",
        unit: "",
        kind: "bool",
        enumList: "",
        min: "0",
        max: "1",
        step: "1",
        defaultVal: "false",
      },
    ]);
    setCompatRules([]);
    setSuperBom([]);
    setSuperRouting([]);
  };

  const loadFamilyForEdit = (f: CustomConfiguratorFamilyDto) => {
    if (!canManageCustomFamilies) return;
    setEditingCode(f.family_code);
    setFamilyCode(f.family_code);
    setName(f.name || "");
    setDescription(f.description || "");
    setPlant(f.plant || defaultPlant);
    setRevision(f.revision || "A");

    const pricingObj =
      f.pricing && typeof f.pricing === "object" ? (f.pricing as Record<string, unknown>) : null;
    setCurrency(String(pricingObj?.currency ?? f.currency ?? "USD"));
    setBasePrice(String(pricingObj?.base_price ?? f.base_price ?? "0.00"));

    const metaObj =
      f.metadata && typeof f.metadata === "object" ? (f.metadata as Record<string, unknown>) : null;
    const rawCad =
      typeof f.cad_file_id === "string"
        ? f.cad_file_id
        : typeof metaObj?.cad_file_id === "string"
          ? metaObj.cad_file_id
          : "";
    setCadFileId(rawCad);

    const parsedChars: DraftCharRow[] = (f.characteristics ?? []).map((raw, idx) => {
      const c = raw as Record<string, unknown>;
      const inner =
        c.characteristic && typeof c.characteristic === "object"
          ? (c.characteristic as Record<string, unknown>)
          : c;
      const typeRaw = String(inner.type ?? c.type ?? "enum").toLowerCase();
      const domain = inner.domain;
      let kind: DraftCharRow["kind"] = "enum";
      let enumList = "";
      let min = "0";
      let max = "100";
      let step = "1";

      if (typeRaw === "bool" || typeRaw === "boolean") {
        kind = "bool";
      } else if (typeRaw === "decimal_range" || typeRaw === "decimal") {
        kind = "decimal_range";
        const domObj = (domain && typeof domain === "object" ? domain : inner) as Record<
          string,
          unknown
        >;
        min = String(domObj.min ?? "0");
        max = String(domObj.max ?? "10");
        step = String(domObj.step ?? "0.5");
      } else if (typeRaw === "int_range" || typeRaw === "int") {
        kind = "int_range";
        const domObj = (domain && typeof domain === "object" ? domain : inner) as Record<
          string,
          unknown
        >;
        min = String(domObj.min ?? "0");
        max = String(domObj.max ?? "100");
        step = String(domObj.step ?? "1");
      } else {
        kind = "enum";
        const arr = Array.isArray(domain)
          ? domain
          : Array.isArray(c.options)
            ? c.options
            : [];
        enumList = arr.map((v) => String(v)).join(", ");
      }

      return {
        key: `edit-c-${idx}-${String(c.name ?? idx)}`,
        name: String(c.name ?? `opt_${idx + 1}`),
        label: String(c.label ?? c.name ?? `Option ${idx + 1}`),
        unit: typeof c.unit === "string" ? c.unit : "",
        kind,
        enumList,
        min,
        max,
        step,
        defaultVal: unwrapCharScalar(c.default),
      };
    });
    if (parsedChars.length > 0) setChars(parsedChars);

    const parsedRules: DraftCompatRuleRow[] = [];
    for (let i = 0; i < (f.rules ?? []).length; i++) {
      const r = f.rules![i] as Record<string, unknown>;
      const ruleKind = String(r.kind ?? "").toLowerCase();
      const whenPair = extractPredicatePair(r.when);
      if (ruleKind === "excludes" || ruleKind === "forbid") {
        const thenPair = extractPredicatePair(r.excludes ?? r.then);
        if (whenPair.char && thenPair.char) {
          parsedRules.push({
            key: `edit-r-${i}`,
            kind: "forbid",
            whenChar: whenPair.char,
            whenVal: whenPair.val,
            thenChar: thenPair.char,
            thenVal: thenPair.val,
            deltaAmount: "",
            deltaDays: "",
            message: String(r.explanation ?? r.message ?? ""),
          });
        }
      } else if (ruleKind === "requires" || ruleKind === "require") {
        const targetChar = typeof r.characteristic === "string" ? r.characteristic : "";
        const allowed = Array.isArray(r.allowed)
          ? r.allowed.map(unwrapCharScalar).filter(Boolean).join(", ")
          : "";
        if (whenPair.char && targetChar) {
          parsedRules.push({
            key: `edit-r-${i}`,
            kind: "require",
            whenChar: whenPair.char,
            whenVal: whenPair.val,
            thenChar: targetChar,
            thenVal: allowed,
            deltaAmount: "",
            deltaDays: "",
            message: String(r.explanation ?? r.message ?? ""),
          });
        }
      }
    }
    const rawPricingRules = Array.isArray(pricingObj?.rules)
      ? (pricingObj!.rules as Array<Record<string, unknown>>)
      : [];
    for (let i = 0; i < rawPricingRules.length; i++) {
      const pr = rawPricingRules[i];
      if (String(pr.kind ?? "").toLowerCase() === "option_adder") {
        const whenPair = extractPredicatePair(pr.condition);
        if (whenPair.char) {
          parsedRules.push({
            key: `edit-pr-${i}`,
            kind: "price_delta",
            whenChar: whenPair.char,
            whenVal: whenPair.val,
            thenChar: "",
            thenVal: "",
            deltaAmount: String(pr.amount ?? "0.00"),
            deltaDays: "",
            message: String(pr.description ?? ""),
          });
        }
      }
    }
    setCompatRules(parsedRules);

    const parsedBom: DraftSuperBomRow[] = (f.super_bom ?? []).map((raw, idx) => {
      const b = raw as Record<string, unknown>;
      const whenPair = extractPredicatePair(b.selection ?? b.when);
      return {
        key: `edit-bom-${idx}`,
        partId: String(b.part_id ?? ""),
        description: String(b.description ?? ""),
        qtyPer: extractQuantityFixed(b.quantity ?? b.qty_per, "1"),
        unit: String(b.unit ?? "ea"),
        whenChar: whenPair.char,
        whenVal: whenPair.val,
      };
    });
    setSuperBom(parsedBom);

    const parsedRouting: DraftSuperRoutingRow[] = (f.super_routing ?? []).map((raw, idx) => {
      const rt = raw as Record<string, unknown>;
      const whenPair = extractPredicatePair(rt.selection ?? rt.when);
      return {
        key: `edit-rt-${idx}`,
        opSeq: String(rt.seq ?? rt.op_seq ?? (idx + 1) * 10),
        operationName: String(rt.description ?? rt.operation_name ?? `Operation ${(idx + 1) * 10}`),
        workCenterId: String(rt.work_center_id ?? ""),
        setupMin: extractQuantityFixed(rt.setup_minutes ?? rt.setup_min, "0"),
        runMinPerUnit: extractQuantityFixed(rt.run_minutes ?? rt.run_min_per_unit, "0"),
        whenChar: whenPair.char,
        whenVal: whenPair.val,
      };
    });
    setSuperRouting(parsedRouting);
  };

  const handleDeleteFamily = async (code: string) => {
    if (!isLiveServerConnected || !canManageCustomFamilies) return;
    setDeletingCode(code);
    try {
      await apiRequest<Record<string, unknown>>(
        `/tenants/${encodeURIComponent(tenant)}/configurator/custom-families/${encodeURIComponent(code)}`,
        { method: "DELETE", query: { company } },
      );
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["configurator-families", tenant] }),
        queryClient.invalidateQueries({ queryKey: ["configurator-custom-families", tenant] }),
      ]);
      if (editingCode === code) {
        resetToNewFamily();
      }
      onToast({
        tone: "ok",
        title: `Deleted Custom Product Family ${code}`,
        detail: "Removed from the workspace configurator catalog.",
      });
    } catch (err) {
      onError(`Delete custom product family ${code}`, err);
    } finally {
      setDeletingCode(null);
    }
  };

  const handleSave = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!isLiveServerConnected || !canManageCustomFamilies) return;

    const code = familyCode.trim().toUpperCase().replace(/\s+/g, "-");
    if (!code || !name.trim()) {
      onToast({ tone: "error", title: "Enter a Family Code and Name." });
      return;
    }

    const builtChars: Array<Record<string, unknown>> = [];
    const charKindMap = new Map<string, DraftCharRow["kind"]>();

    for (const c of chars) {
      const cname = normalizeCharCode(c.name);
      if (!cname) continue;
      charKindMap.set(cname, c.kind);
      if (c.kind === "enum") {
        const domain = c.enumList
          .split(",")
          .map((s) => s.trim())
          .filter(Boolean);
        if (domain.length === 0) {
          onToast({ tone: "error", title: `Characteristic "${c.label || cname}" needs at least one option.` });
          return;
        }
        const defVal = domain.includes(c.defaultVal.trim()) ? c.defaultVal.trim() : domain[0];
        builtChars.push({
          name: cname,
          label: c.label.trim() || cname,
          unit: c.unit.trim() || undefined,
          required: true,
          characteristic: { type: "enum", domain },
          default: { kind: "enum", value: defVal },
        });
      } else if (c.kind === "int_range") {
        const min = Number.parseInt(c.min, 10) || 0;
        const max = Math.max(min, Number.parseInt(c.max, 10) || min + 10);
        const step = Math.max(1, Number.parseInt(c.step, 10) || 1);
        const rawDef = Number.parseInt(c.defaultVal, 10);
        const alignedDef =
          Number.isFinite(rawDef) && rawDef >= min && rawDef <= max && (rawDef - min) % step === 0
            ? rawDef
            : min;
        builtChars.push({
          name: cname,
          label: c.label.trim() || cname,
          unit: c.unit.trim() || undefined,
          required: true,
          characteristic: { type: "int_range", domain: { min, max, step } },
          default: { kind: "int", value: alignedDef },
        });
      } else if (c.kind === "decimal_range") {
        const min = parseDecimal(c.min);
        const max = Math.max(min, parseDecimal(c.max));
        const step = Math.max(0, parseDecimal(c.step));
        const rawDef = c.defaultVal.trim() !== "" ? parseDecimal(c.defaultVal) : min;
        const clampedDef = rawDef >= min && rawDef <= max ? rawDef : min;
        builtChars.push({
          name: cname,
          label: c.label.trim() || cname,
          unit: c.unit.trim() || undefined,
          required: true,
          characteristic: {
            type: "decimal_range",
            domain: { min: String(min), max: String(max), step: String(step) },
          },
          default: { kind: "decimal", value: String(clampedDef) },
        });
      } else {
        const defBool = c.defaultVal.trim().toLowerCase() === "true";
        builtChars.push({
          name: cname,
          label: c.label.trim() || cname,
          unit: c.unit.trim() || undefined,
          required: true,
          characteristic: { type: "bool" },
          default: { kind: "bool", value: defBool },
        });
      }
    }

    if (builtChars.length === 0) {
      onToast({ tone: "error", title: "Add at least one configurable option characteristic." });
      return;
    }

    const builtCompatRules: Array<Record<string, unknown>> = [];
    for (let i = 0; i < compatRules.length; i++) {
      const r = compatRules[i];
      const wChar = normalizeCharCode(r.whenChar);
      if (!wChar || !charKindMap.has(wChar) || !r.whenVal.trim()) continue;
      const wVal = coerceTypedCharValue(r.whenVal, charKindMap.get(wChar));
      const whenObj: Record<string, unknown> = { [wChar]: wVal };

      if (r.kind === "forbid") {
        const tChar = normalizeCharCode(r.thenChar);
        if (!tChar || !charKindMap.has(tChar) || !r.thenVal.trim()) {
          onToast({ tone: "error", title: `Rule #${i + 1} (Forbid) requires both a condition and a forbidden option value.` });
          return;
        }
        const tVal = coerceTypedCharValue(r.thenVal, charKindMap.get(tChar));
        builtCompatRules.push({
          id: `CR-${i + 1}`,
          kind: "forbid",
          when: whenObj,
          then: { [tChar]: tVal },
          message: r.message.trim() || undefined,
        });
      } else if (r.kind === "require") {
        const tChar = normalizeCharCode(r.thenChar);
        if (!tChar || !charKindMap.has(tChar) || !r.thenVal.trim()) {
          onToast({ tone: "error", title: `Rule #${i + 1} (Require) requires a target characteristic and allowed value.` });
          return;
        }
        const tKind = charKindMap.get(tChar);
        const parts = r.thenVal
          .split(",")
          .map((s) => s.trim())
          .filter(Boolean)
          .map((s) => coerceTypedCharValue(s, tKind));
        builtCompatRules.push({
          id: `CR-${i + 1}`,
          kind: "require",
          when: whenObj,
          then: { [tChar]: parts.length > 1 ? parts : parts[0] },
          message: r.message.trim() || undefined,
        });
      } else if (r.kind === "price_delta") {
        const amt = parseDecimal(r.deltaAmount);
        if (amt === 0) continue;
        builtCompatRules.push({
          id: `CR-${i + 1}`,
          kind: "price_delta",
          when: whenObj,
          delta_amount: amt.toFixed(2),
          message: r.message.trim() || `${wChar} = ${r.whenVal}`,
        });
      } else if (r.kind === "lead_time_delta_days") {
        const days = Number.parseInt(r.deltaDays, 10);
        if (!Number.isFinite(days) || days === 0) continue;
        builtCompatRules.push({
          id: `CR-${i + 1}`,
          kind: "lead_time_delta_days",
          when: whenObj,
          delta_days: days,
          message: r.message.trim() || `Lead time ${days > 0 ? `+${days}` : days}d`,
        });
      }
    }

    const builtSuperBom = superBom
      .filter((row) => row.partId.trim())
      .map((row, idx) => {
        const wChar = normalizeCharCode(row.whenChar);
        const when =
          wChar && charKindMap.has(wChar) && row.whenVal.trim()
            ? { [wChar]: coerceTypedCharValue(row.whenVal, charKindMap.get(wChar)) }
            : undefined;
        return {
          item_no: (idx + 1) * 10,
          part_id: row.partId.trim(),
          description: row.description.trim() || undefined,
          qty_per: Math.max(0.0001, parseDecimal(row.qtyPer) || 1).toString(),
          unit: row.unit.trim() || "ea",
          when,
        };
      });

    const builtSuperRouting = superRouting
      .filter((row) => row.workCenterId.trim())
      .map((row, idx) => {
        const wChar = normalizeCharCode(row.whenChar);
        const when =
          wChar && charKindMap.has(wChar) && row.whenVal.trim()
            ? { [wChar]: coerceTypedCharValue(row.whenVal, charKindMap.get(wChar)) }
            : undefined;
        return {
          op_seq: Number.parseInt(row.opSeq, 10) || (idx + 1) * 10,
          operation_name: row.operationName.trim() || `Operation ${(idx + 1) * 10}`,
          work_center_id: row.workCenterId.trim(),
          setup_min: Math.max(0, parseDecimal(row.setupMin) || 0).toString(),
          run_min_per_unit: Math.max(0, parseDecimal(row.runMinPerUnit) || 0).toString(),
          when,
        };
      });

    const payload: Record<string, unknown> = {
      company,
      family_code: code,
      name: name.trim(),
      description: description.trim(),
      plant: plant.trim() || defaultPlant,
      revision: revision.trim() || "A",
      active: true,
      currency: currency.trim().toUpperCase() || "USD",
      base_price: Math.max(0, parseDecimal(basePrice)).toFixed(2),
      characteristics: builtChars,
      compatibility_rules: builtCompatRules,
      super_bom: builtSuperBom,
      super_routing: builtSuperRouting,
      ...(cadFileId.trim() ? { cad_file_id: cadFileId.trim() } : {}),
    };

    setSaving(true);
    try {
      if (editingCode) {
        await apiRequest<Record<string, unknown>>(
          `/tenants/${encodeURIComponent(tenant)}/configurator/custom-families/${encodeURIComponent(editingCode)}`,
          { method: "PUT", body: { ...payload, family_code: editingCode } },
        );
      } else {
        await bomcadApi.upsertCustomConfiguratorFamily(tenant, payload);
      }
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["configurator-families", tenant] }),
        queryClient.invalidateQueries({ queryKey: ["configurator-custom-families", tenant] }),
      ]);
      const savedCode = editingCode ?? code;
      onToast({
        tone: "ok",
        title: editingCode
          ? `Updated Custom Product Family ${savedCode}`
          : `Saved Custom Product Family ${savedCode}`,
        detail: `${countOf(builtChars.length, "option")}, ${countOf(builtCompatRules.length, "rule")}, ${countOf(builtSuperBom.length, "BOM line")}, ${countOf(builtSuperRouting.length, "routing op")}.`,
      });
      setEditingCode(null);
      onSavedFamily(savedCode);
      onClose();
    } catch (err) {
      onError(`Save custom product family ${editingCode ?? code}`, err);
    } finally {
      setSaving(false);
    }
  };

  return (
    <DrawerModal
      open={open}
      onClose={onClose}
      variant="drawer"
      width="xl"
      testId="sales-custom-family-drawer"
      title={showHanaTabs ? "Custom Product Families (CU50)" : "Custom Product Families"}
      subtitle={
        canManageCustomFamilies
          ? "Author configurable product families with option domains, compatibility rules, pricing & lead-time deltas, super-BOM, super-routing, and 3D CAD links."
          : "View saved configurable product families and select one to configure a variant."
      }
      footer={
        canManageCustomFamilies ? (
          <div style={{ display: "flex", justifyContent: "flex-end", gap: 8 }}>
            <button type="button" className="btn" onClick={onClose}>
              Cancel
            </button>
            <button
              type="submit"
              form="custom-family-form"
              className="btn btn-primary"
              data-testid="custom-family-save-btn"
              disabled={saving || !isLiveServerConnected}
            >
              <Save size={13} />
              <span>
                {saving ? "Saving…" : editingCode ? "Update Custom Family" : "Save Custom Family"}
              </span>
            </button>
          </div>
        ) : (
          <div
            style={{
              display: "flex",
              justifyContent: "space-between",
              alignItems: "center",
              width: "100%",
              gap: 8,
            }}
          >
            <span
              className="cell-muted"
              style={{ fontSize: "var(--text-xs)" }}
              data-testid="custom-family-engineering-only-note"
            >
              Custom product families are authored by Engineering.
            </span>
            <button type="button" className="btn" onClick={onClose}>
              Done
            </button>
          </div>
        )
      }
    >
      <div style={{ display: "flex", flexDirection: "column", gap: "var(--gap-md)" }}>
        {(existingCustom.length > 0 || !canManageCustomFamilies) && (
          <div className="card">
            <div className="card-header">
              <h3 className="card-title" style={{ fontSize: "var(--text-sm)" }}>
                <Box size={13} />
                <span>Saved Workspace Families</span>
              </h3>
              <span
                className={
                  existingCustom.length > 0 ? "badge badge-teal mono" : "badge badge-neutral mono"
                }
              >
                {existingCustom.length}
              </span>
            </div>
            {existingCustom.length === 0 ? (
              <div className="card-body" style={{ fontSize: "var(--text-sm)", color: "var(--text-muted)" }}>
                {customFamiliesQuery.isLoading
                  ? "Loading custom product families…"
                  : "No custom product families have been published yet. Engineering manages configurable product families."}
              </div>
            ) : (
              <div className="table-wrap">
                <table className="data-table">
                  <thead>
                    <tr>
                      <th>Code</th>
                      <th>Name</th>
                      <th>Plant</th>
                      <th className="align-right">Options</th>
                      <th className="align-right">Actions</th>
                    </tr>
                  </thead>
                  <tbody>
                    {existingCustom.map((f) => (
                      <tr key={f.family_code}>
                        <td className="mono" style={{ fontWeight: 650 }}>
                          {f.family_code}
                        </td>
                        <td>{f.name}</td>
                        <td className="mono">{f.plant || "MAIN"}</td>
                        <td className="align-right mono num">{(f.characteristics ?? []).length}</td>
                        <td className="r">
                          <RowActionMenu
                            primary={{
                              label: "Configure Variant",
                              onClick: () => {
                                onSavedFamily(f.family_code);
                                onClose();
                              },
                            }}
                            secondary={
                              canManageCustomFamilies
                                ? {
                                    label: "Edit",
                                    testId: `custom-family-edit-${f.family_code}`,
                                    onClick: () => loadFamilyForEdit(f),
                                  }
                                : undefined
                            }
                            overflow={
                              canManageCustomFamilies
                                ? [
                                    {
                                      label: deletingCode === f.family_code ? "Deleting…" : "Delete",
                                      tone: "danger" as const,
                                      testId: `custom-family-delete-${f.family_code}`,
                                      disabled: deletingCode === f.family_code,
                                      onClick: () => void handleDeleteFamily(f.family_code),
                                    },
                                  ]
                                : []
                            }
                            menuLabel={`Actions for ${f.family_code}`}
                          />
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            )}
          </div>
        )}

        {canManageCustomFamilies && (
          <form
            id="custom-family-form"
            onSubmit={(e) => void handleSave(e)}
            style={{ display: "flex", flexDirection: "column", gap: 14 }}
          >
          {editingCode && (
            <div
              data-testid="custom-family-editing-banner"
              style={{
                display: "flex",
                alignItems: "center",
                justifyContent: "space-between",
                gap: 8,
                padding: "8px 10px",
                borderRadius: "var(--radius-sm)",
                border: "1px solid var(--border-hairline)",
                background: "var(--bg-subtle)",
                fontSize: "var(--text-xs)",
              }}
            >
              <span>
                Editing custom family <strong className="mono">{editingCode}</strong>
              </span>
              <button
                type="button"
                className="btn"
                style={{ fontSize: "var(--text-xs)", padding: "2px 8px" }}
                onClick={resetToNewFamily}
              >
                New Family
              </button>
            </div>
          )}
          <div className="form-grid">
            <div className="field">
              <label htmlFor="cf-code">Family Code</label>
              <input
                id="cf-code"
                data-testid="custom-family-code-input"
                className="input mono"
                value={familyCode}
                disabled={Boolean(editingCode)}
                onChange={(e) => setFamilyCode(e.target.value)}
                required
              />
            </div>
            <div className="field">
              <label htmlFor="cf-name">Product Family Name</label>
              <input
                id="cf-name"
                data-testid="custom-family-name-input"
                className="input"
                value={name}
                onChange={(e) => setName(e.target.value)}
                required
              />
            </div>
            <div className="field">
              <label htmlFor="cf-plant">Default Plant</label>
              <select
                id="cf-plant"
                className="select"
                value={plant}
                onChange={(e) => setPlant(e.target.value)}
              >
                {plants.length > 0 ? (
                  plants.map((p) => {
                    const pid = p.data.plant_id || p.id;
                    return (
                      <option key={pid} value={pid}>
                        {p.data.name ? `${p.data.name} (${pid})` : pid}
                      </option>
                    );
                  })
                ) : (
                  <option value={defaultPlant}>{defaultPlant}</option>
                )}
              </select>
            </div>
            <div className="field">
              <label htmlFor="cf-rev">Revision</label>
              <input
                id="cf-rev"
                className="input mono"
                value={revision}
                onChange={(e) => setRevision(e.target.value)}
              />
            </div>
            <div className="field">
              <label htmlFor="cf-ccy">Currency</label>
              <select
                id="cf-ccy"
                className="select mono"
                value={currency}
                onChange={(e) => setCurrency(e.target.value)}
              >
                {["USD", "EUR", "GBP", "CAD"].map((c) => (
                  <option key={c} value={c}>
                    {c}
                  </option>
                ))}
              </select>
            </div>
            <div className="field">
              <label htmlFor="cf-base-price">Base Unit Price</label>
              <input
                id="cf-base-price"
                type="number"
                step="0.01"
                min={0}
                className="input mono num"
                value={basePrice}
                onChange={(e) => setBasePrice(e.target.value)}
              />
            </div>
          </div>

          <div className="form-grid">
            <div className="field">
              <label htmlFor="cf-desc">Description</label>
              <input
                id="cf-desc"
                className="input"
                value={description}
                onChange={(e) => setDescription(e.target.value)}
                placeholder="Short customer-facing description"
              />
            </div>
            <div className="field">
              <label htmlFor="cf-cad-file">Base 3D CAD File ID (optional)</label>
              {cadFileOptions.length > 0 ? (
                <select
                  id="cf-cad-file"
                  data-testid="custom-family-cad-select"
                  className="select mono"
                  value={cadFileId}
                  onChange={(e) => setCadFileId(e.target.value)}
                >
                  <option value="">None</option>
                  {cadFileOptions.map((f) => (
                    <option key={f.file_id} value={f.file_id}>
                      {f.filename} ({f.file_id})
                    </option>
                  ))}
                </select>
              ) : (
                <input
                  id="cf-cad-file"
                  data-testid="custom-family-cad-input"
                  className="input mono"
                  value={cadFileId}
                  onChange={(e) => setCadFileId(e.target.value)}
                  placeholder="Optional uploaded CAD file ID"
                />
              )}
            </div>
          </div>

          {/* Configurable Options */}
          <div className="card">
            <div className="card-header">
              <h3 className="card-title" style={{ fontSize: "var(--text-sm)" }}>
                <Sliders size={13} />
                <span>Configurable Options</span>
              </h3>
              <button
                type="button"
                className="btn"
                style={{ fontSize: "var(--text-xs)", padding: "2px 8px" }}
                onClick={() =>
                  setChars((prev) => [
                    ...prev,
                    {
                      key: `c-${Date.now()}`,
                      name: `option_${prev.length + 1}`,
                      label: `Option ${prev.length + 1}`,
                      unit: "",
                      kind: "enum",
                      enumList: "Standard, Heavy Duty",
                      min: "1",
                      max: "10",
                      step: "1",
                      defaultVal: "Standard",
                    },
                  ])
                }
              >
                <Plus size={11} />
                <span>Add Option</span>
              </button>
            </div>
            <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 10 }}>
              {chars.map((c) => (
                <div
                  key={c.key}
                  style={{
                    padding: 10,
                    borderRadius: "var(--radius-sm)",
                    border: "1px solid var(--border-hairline)",
                    background: "var(--bg-panel)",
                    display: "flex",
                    flexDirection: "column",
                    gap: 8,
                  }}
                >
                  <div style={{ display: "grid", gridTemplateColumns: "1fr 1.2fr 120px 70px 34px", gap: 6 }}>
                    <input
                      className="input mono"
                      value={c.name}
                      onChange={(e) =>
                        setChars((prev) =>
                          prev.map((row) => (row.key === c.key ? { ...row, name: e.target.value } : row)),
                        )
                      }
                      placeholder="key_name"
                      aria-label="Characteristic key"
                    />
                    <input
                      className="input"
                      value={c.label}
                      onChange={(e) =>
                        setChars((prev) =>
                          prev.map((row) => (row.key === c.key ? { ...row, label: e.target.value } : row)),
                        )
                      }
                      placeholder="Display Label"
                      aria-label="Characteristic label"
                    />
                    <select
                      className="select"
                      value={c.kind}
                      onChange={(e) =>
                        setChars((prev) =>
                          prev.map((row) =>
                            row.key === c.key
                              ? { ...row, kind: e.target.value as DraftCharRow["kind"] }
                              : row,
                          ),
                        )
                      }
                    >
                      <option value="enum">Choice List</option>
                      <option value="int_range">Integer Range</option>
                      <option value="decimal_range">Decimal Range</option>
                      <option value="bool">Yes / No</option>
                    </select>
                    <input
                      className="input mono"
                      value={c.unit}
                      onChange={(e) =>
                        setChars((prev) =>
                          prev.map((row) => (row.key === c.key ? { ...row, unit: e.target.value } : row)),
                        )
                      }
                      placeholder="Unit"
                      aria-label="Unit"
                    />
                    <button
                      type="button"
                      className="btn btn-icon btn-ghost"
                      disabled={chars.length <= 1}
                      onClick={() => setChars((prev) => prev.filter((row) => row.key !== c.key))}
                      aria-label="Remove option"
                    >
                      <Trash2 size={12} />
                    </button>
                  </div>

                  {c.kind === "enum" && (
                    <div style={{ display: "grid", gridTemplateColumns: "2fr 1fr", gap: 6 }}>
                      <input
                        className="input"
                        value={c.enumList}
                        onChange={(e) =>
                          setChars((prev) =>
                            prev.map((row) =>
                              row.key === c.key ? { ...row, enumList: e.target.value } : row,
                            ),
                          )
                        }
                        placeholder="Comma-separated choices (e.g. 6061-T6, 304SS, 316L)"
                      />
                      <input
                        className="input"
                        value={c.defaultVal}
                        onChange={(e) =>
                          setChars((prev) =>
                            prev.map((row) =>
                              row.key === c.key ? { ...row, defaultVal: e.target.value } : row,
                            ),
                          )
                        }
                        placeholder="Default choice"
                      />
                    </div>
                  )}

                  {(c.kind === "int_range" || c.kind === "decimal_range") && (
                    <div style={{ display: "grid", gridTemplateColumns: "repeat(4, 1fr)", gap: 6 }}>
                      <input
                        type="number"
                        step={c.kind === "decimal_range" ? "any" : "1"}
                        className="input mono num"
                        value={c.min}
                        onChange={(e) =>
                          setChars((prev) =>
                            prev.map((row) => (row.key === c.key ? { ...row, min: e.target.value } : row)),
                          )
                        }
                        placeholder="Min"
                      />
                      <input
                        type="number"
                        step={c.kind === "decimal_range" ? "any" : "1"}
                        className="input mono num"
                        value={c.max}
                        onChange={(e) =>
                          setChars((prev) =>
                            prev.map((row) => (row.key === c.key ? { ...row, max: e.target.value } : row)),
                          )
                        }
                        placeholder="Max"
                      />
                      <input
                        type="number"
                        step={c.kind === "decimal_range" ? "any" : "1"}
                        min={0}
                        className="input mono num"
                        value={c.step}
                        onChange={(e) =>
                          setChars((prev) =>
                            prev.map((row) => (row.key === c.key ? { ...row, step: e.target.value } : row)),
                          )
                        }
                        placeholder={c.kind === "decimal_range" ? "Step (0 = any)" : "Step"}
                      />
                      <input
                        type="number"
                        step={c.kind === "decimal_range" ? "any" : "1"}
                        className="input mono num"
                        value={c.defaultVal}
                        onChange={(e) =>
                          setChars((prev) =>
                            prev.map((row) =>
                              row.key === c.key ? { ...row, defaultVal: e.target.value } : row,
                            ),
                          )
                        }
                        placeholder="Default"
                      />
                    </div>
                  )}
                </div>
              ))}
            </div>
          </div>

          {/* Compatibility, Pricing & Lead-Time Rules */}
          <div className="card">
            <div className="card-header">
              <h3 className="card-title" style={{ fontSize: "var(--text-sm)" }}>
                <ShieldAlert size={13} />
                <span>Compatibility, Pricing &amp; Lead-Time Rules</span>
              </h3>
              <button
                type="button"
                className="btn"
                data-testid="custom-family-add-rule-btn"
                style={{ fontSize: "var(--text-xs)", padding: "2px 8px" }}
                onClick={() =>
                  setCompatRules((prev) => [
                    ...prev,
                    {
                      key: `r-${Date.now()}`,
                      kind: "forbid",
                      whenChar: chars[0]?.name ?? "",
                      whenVal: "",
                      thenChar: chars[1]?.name ?? chars[0]?.name ?? "",
                      thenVal: "",
                      deltaAmount: "50.00",
                      deltaDays: "3",
                      message: "",
                    },
                  ])
                }
              >
                <Plus size={11} />
                <span>Add Rule</span>
              </button>
            </div>
            <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 8 }}>
              {compatRules.length === 0 ? (
                <div style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                  No rules configured — all combinations are valid at base price and lead time.
                </div>
              ) : (
                compatRules.map((r) => (
                  <div
                    key={r.key}
                    style={{
                      padding: 8,
                      borderRadius: "var(--radius-sm)",
                      border: "1px solid var(--border-hairline)",
                      background: "var(--bg-panel)",
                      display: "flex",
                      flexDirection: "column",
                      gap: 6,
                    }}
                  >
                    <div
                      style={{
                        display: "grid",
                        gridTemplateColumns: "150px 1fr 1fr 1fr 1fr 34px",
                        gap: 6,
                        alignItems: "center",
                      }}
                    >
                      <select
                        className="select"
                        value={r.kind}
                        onChange={(e) =>
                          setCompatRules((prev) =>
                            prev.map((row) =>
                              row.key === r.key
                                ? { ...row, kind: e.target.value as CompatRuleKind }
                                : row,
                            ),
                          )
                        }
                      >
                        <option value="forbid">Forbid Combo</option>
                        <option value="require">Require Option</option>
                        <option value="price_delta">Price Delta</option>
                        <option value="lead_time_delta_days">Lead Time Delta</option>
                      </select>

                      <select
                        className="select mono"
                        value={r.whenChar}
                        onChange={(e) =>
                          setCompatRules((prev) =>
                            prev.map((row) => (row.key === r.key ? { ...row, whenChar: e.target.value } : row)),
                          )
                        }
                        aria-label="When characteristic"
                      >
                        {chars.map((c) => (
                          <option key={c.key} value={c.name}>
                            When {c.name}
                          </option>
                        ))}
                      </select>

                      <input
                        className="input mono"
                        value={r.whenVal}
                        onChange={(e) =>
                          setCompatRules((prev) =>
                            prev.map((row) => (row.key === r.key ? { ...row, whenVal: e.target.value } : row)),
                          )
                        }
                        placeholder="When value"
                      />

                      {r.kind === "forbid" || r.kind === "require" ? (
                        <>
                          <select
                            className="select mono"
                            value={r.thenChar}
                            onChange={(e) =>
                              setCompatRules((prev) =>
                                prev.map((row) =>
                                  row.key === r.key ? { ...row, thenChar: e.target.value } : row,
                                ),
                              )
                            }
                            aria-label="Target characteristic"
                          >
                            {chars.map((c) => (
                              <option key={c.key} value={c.name}>
                                {r.kind === "forbid" ? "Forbid" : "Require"} {c.name}
                              </option>
                            ))}
                          </select>
                          <input
                            className="input mono"
                            value={r.thenVal}
                            onChange={(e) =>
                              setCompatRules((prev) =>
                                prev.map((row) =>
                                  row.key === r.key ? { ...row, thenVal: e.target.value } : row,
                                ),
                              )
                            }
                            placeholder={r.kind === "require" ? "Allowed value(s)" : "Forbidden value"}
                          />
                        </>
                      ) : r.kind === "price_delta" ? (
                        <input
                          type="number"
                          step="0.01"
                          className="input mono num"
                          style={{ gridColumn: "span 2" }}
                          value={r.deltaAmount}
                          onChange={(e) =>
                            setCompatRules((prev) =>
                              prev.map((row) =>
                                row.key === r.key ? { ...row, deltaAmount: e.target.value } : row,
                              ),
                            )
                          }
                          placeholder="Price delta (+ / -)"
                        />
                      ) : (
                        <input
                          type="number"
                          step="1"
                          className="input mono num"
                          style={{ gridColumn: "span 2" }}
                          value={r.deltaDays}
                          onChange={(e) =>
                            setCompatRules((prev) =>
                              prev.map((row) =>
                                row.key === r.key ? { ...row, deltaDays: e.target.value } : row,
                              ),
                            )
                          }
                          placeholder="Lead time delta (days)"
                        />
                      )}

                      <button
                        type="button"
                        className="btn btn-icon btn-ghost"
                        onClick={() => setCompatRules((prev) => prev.filter((row) => row.key !== r.key))}
                        aria-label="Remove rule"
                      >
                        <Trash2 size={12} />
                      </button>
                    </div>
                    <input
                      className="input"
                      value={r.message}
                      onChange={(e) =>
                        setCompatRules((prev) =>
                          prev.map((row) => (row.key === r.key ? { ...row, message: e.target.value } : row)),
                        )
                      }
                      placeholder="Plain-English explanation or label shown to reps"
                    />
                  </div>
                ))
              )}
            </div>
          </div>

          {/* Super-BOM Lines */}
          <div className="card">
            <div className="card-header">
              <h3 className="card-title" style={{ fontSize: "var(--text-sm)" }}>
                <Layers size={13} />
                <span>Super-BOM Components</span>
              </h3>
              <button
                type="button"
                className="btn"
                data-testid="custom-family-add-bom-btn"
                style={{ fontSize: "var(--text-xs)", padding: "2px 8px" }}
                onClick={() =>
                  setSuperBom((prev) => [
                    ...prev,
                    {
                      key: `b-${Date.now()}`,
                      partId: "",
                      description: "",
                      qtyPer: "1",
                      unit: "ea",
                      whenChar: "",
                      whenVal: "",
                    },
                  ])
                }
              >
                <Plus size={11} />
                <span>Add Component</span>
              </button>
            </div>
            <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 6 }}>
              {superBom.length === 0 ? (
                <div style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                  Add unconditional or option-driven BOM components for live multi-plant stock and cost roll-up.
                </div>
              ) : (
                superBom.map((b) => (
                  <div
                    key={b.key}
                    style={{
                      display: "grid",
                      gridTemplateColumns: "1.1fr 1.2fr 70px 64px 1fr 0.9fr 34px",
                      gap: 6,
                    }}
                  >
                    <input
                      className="input mono"
                      value={b.partId}
                      onChange={(e) =>
                        setSuperBom((prev) =>
                          prev.map((row) => (row.key === b.key ? { ...row, partId: e.target.value } : row)),
                        )
                      }
                      placeholder="Part ID / SKU"
                    />
                    <input
                      className="input"
                      value={b.description}
                      onChange={(e) =>
                        setSuperBom((prev) =>
                          prev.map((row) => (row.key === b.key ? { ...row, description: e.target.value } : row)),
                        )
                      }
                      placeholder="Description (optional)"
                    />
                    <input
                      type="number"
                      step="0.01"
                      min={0}
                      className="input mono num"
                      value={b.qtyPer}
                      onChange={(e) =>
                        setSuperBom((prev) =>
                          prev.map((row) => (row.key === b.key ? { ...row, qtyPer: e.target.value } : row)),
                        )
                      }
                      placeholder="Qty"
                    />
                    <input
                      className="input mono"
                      value={b.unit}
                      onChange={(e) =>
                        setSuperBom((prev) =>
                          prev.map((row) => (row.key === b.key ? { ...row, unit: e.target.value } : row)),
                        )
                      }
                      placeholder="ea"
                    />
                    <select
                      className="select mono"
                      value={b.whenChar}
                      onChange={(e) =>
                        setSuperBom((prev) =>
                          prev.map((row) => (row.key === b.key ? { ...row, whenChar: e.target.value } : row)),
                        )
                      }
                    >
                      <option value="">Always include</option>
                      {chars.map((c) => (
                        <option key={c.key} value={c.name}>
                          If {c.name} =
                        </option>
                      ))}
                    </select>
                    <input
                      className="input mono"
                      disabled={!b.whenChar}
                      value={b.whenVal}
                      onChange={(e) =>
                        setSuperBom((prev) =>
                          prev.map((row) => (row.key === b.key ? { ...row, whenVal: e.target.value } : row)),
                        )
                      }
                      placeholder="Value"
                    />
                    <button
                      type="button"
                      className="btn btn-icon btn-ghost"
                      onClick={() => setSuperBom((prev) => prev.filter((row) => row.key !== b.key))}
                      aria-label="Remove component"
                    >
                      <Trash2 size={12} />
                    </button>
                  </div>
                ))
              )}
            </div>
          </div>

          {/* Super-Routing Operations */}
          <div className="card">
            <div className="card-header">
              <h3 className="card-title" style={{ fontSize: "var(--text-sm)" }}>
                <GitBranch size={13} />
                <span>Super-Routing Operations</span>
              </h3>
              <button
                type="button"
                className="btn"
                data-testid="custom-family-add-routing-btn"
                style={{ fontSize: "var(--text-xs)", padding: "2px 8px" }}
                onClick={() =>
                  setSuperRouting((prev) => [
                    ...prev,
                    {
                      key: `rt-${Date.now()}`,
                      opSeq: String((prev.length + 1) * 10),
                      operationName: "CNC Machining",
                      workCenterId: "WC-CNC-01",
                      setupMin: "30",
                      runMinPerUnit: "15",
                      whenChar: "",
                      whenVal: "",
                    },
                  ])
                }
              >
                <Plus size={11} />
                <span>Add Operation</span>
              </button>
            </div>
            <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 6 }}>
              {superRouting.length === 0 ? (
                <div style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                  Add shop routing operations to calculate machine hours, shop lead time, and labor cost.
                </div>
              ) : (
                superRouting.map((rt) => (
                  <div
                    key={rt.key}
                    style={{
                      display: "grid",
                      gridTemplateColumns: "60px 1.2fr 1fr 74px 74px 1fr 0.8fr 34px",
                      gap: 6,
                    }}
                  >
                    <input
                      type="number"
                      className="input mono num"
                      value={rt.opSeq}
                      onChange={(e) =>
                        setSuperRouting((prev) =>
                          prev.map((row) => (row.key === rt.key ? { ...row, opSeq: e.target.value } : row)),
                        )
                      }
                      placeholder="Seq"
                    />
                    <input
                      className="input"
                      value={rt.operationName}
                      onChange={(e) =>
                        setSuperRouting((prev) =>
                          prev.map((row) =>
                            row.key === rt.key ? { ...row, operationName: e.target.value } : row,
                          ),
                        )
                      }
                      placeholder="Operation name"
                    />
                    <input
                      className="input mono"
                      value={rt.workCenterId}
                      onChange={(e) =>
                        setSuperRouting((prev) =>
                          prev.map((row) =>
                            row.key === rt.key ? { ...row, workCenterId: e.target.value } : row,
                          ),
                        )
                      }
                      placeholder="Work center"
                    />
                    <input
                      type="number"
                      min={0}
                      className="input mono num"
                      value={rt.setupMin}
                      onChange={(e) =>
                        setSuperRouting((prev) =>
                          prev.map((row) => (row.key === rt.key ? { ...row, setupMin: e.target.value } : row)),
                        )
                      }
                      placeholder="Setup m"
                    />
                    <input
                      type="number"
                      min={0}
                      className="input mono num"
                      value={rt.runMinPerUnit}
                      onChange={(e) =>
                        setSuperRouting((prev) =>
                          prev.map((row) =>
                            row.key === rt.key ? { ...row, runMinPerUnit: e.target.value } : row,
                          ),
                        )
                      }
                      placeholder="Run m"
                    />
                    <select
                      className="select mono"
                      value={rt.whenChar}
                      onChange={(e) =>
                        setSuperRouting((prev) =>
                          prev.map((row) => (row.key === rt.key ? { ...row, whenChar: e.target.value } : row)),
                        )
                      }
                    >
                      <option value="">Always run</option>
                      {chars.map((c) => (
                        <option key={c.key} value={c.name}>
                          If {c.name} =
                        </option>
                      ))}
                    </select>
                    <input
                      className="input mono"
                      disabled={!rt.whenChar}
                      value={rt.whenVal}
                      onChange={(e) =>
                        setSuperRouting((prev) =>
                          prev.map((row) => (row.key === rt.key ? { ...row, whenVal: e.target.value } : row)),
                        )
                      }
                      placeholder="Value"
                    />
                    <button
                      type="button"
                      className="btn btn-icon btn-ghost"
                      onClick={() => setSuperRouting((prev) => prev.filter((row) => row.key !== rt.key))}
                      aria-label="Remove operation"
                    >
                      <Trash2 size={12} />
                    </button>
                  </div>
                ))
              )}
            </div>
          </div>
          </form>
        )}
      </div>
    </DrawerModal>
  );
}
