import React, { useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Box, GitBranch, Layers, Plus, Save, ShieldAlert, Sliders, Trash2 } from "lucide-react";
import { bomcadApi } from "../../api/client";
import { DrawerModal } from "../../components/DrawerModal";
import { RowActionMenu } from "../../components/RowActionMenu";
import { parseDecimal } from "../../lib/format";
import { useCapabilities } from "../../state/AppStateContext";
import type { PlantRecord } from "../../types/domain";

export interface SalesCustomFamilyDrawerProps {
  open: boolean;
  onClose: () => void;
  tenant: string;
  company: string;
  isLiveServerConnected: boolean;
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
  kind: "enum" | "int_range" | "bool";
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
  return trimmed;
}

export function SalesCustomFamilyDrawer({
  open,
  onClose,
  tenant,
  company,
  isLiveServerConnected,
  plants,
  onSavedFamily,
  onToast,
  onError,
}: SalesCustomFamilyDrawerProps) {
  const caps = useCapabilities();
  const canAuthorFamily =
    !caps.is_agent && (caps.can_configure_quote || caps.can_edit_engineering_master || caps.is_admin);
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
    enabled: open && isLiveServerConnected,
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
  const [saving, setSaving] = useState(false);

  const handleSave = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!isLiveServerConnected) return;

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
      await bomcadApi.upsertCustomConfiguratorFamily(tenant, payload);
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["configurator-families", tenant] }),
        queryClient.invalidateQueries({ queryKey: ["configurator-custom-families", tenant] }),
      ]);
      onToast({
        tone: "ok",
        title: `Saved Custom Product Family ${code}`,
        detail: `${builtChars.length} option(s), ${builtCompatRules.length} rule(s), ${builtSuperBom.length} BOM line(s), ${builtSuperRouting.length} routing op(s).`,
      });
      onSavedFamily(code);
      onClose();
    } catch (err) {
      onError(`Save custom product family ${code}`, err);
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
      title="Custom Product Families (CU50)"
      subtitle="Author configurable product families with option domains, compatibility rules, pricing & lead-time deltas, super-BOM, super-routing, and 3D CAD links."
      footer={
        <div style={{ display: "flex", justifyContent: "flex-end", gap: 8 }}>
          <button type="button" className="btn" onClick={onClose}>
            Cancel
          </button>
          <button
            type="submit"
            form="custom-family-form"
            className="btn btn-primary"
            data-testid="custom-family-save-btn"
            disabled={saving || !isLiveServerConnected || !canAuthorFamily}
            title={!canAuthorFamily ? "Your role does not have configurator authoring permission" : undefined}
          >
            <Save size={13} />
            <span>{saving ? "Saving…" : "Save Custom Family"}</span>
          </button>
        </div>
      }
    >
      <div style={{ display: "flex", flexDirection: "column", gap: "var(--gap-md)" }}>
        {existingCustom.length > 0 && (
          <div className="card">
            <div className="card-header">
              <h3 className="card-title" style={{ fontSize: "var(--text-sm)" }}>
                <Box size={13} />
                <span>Saved Workspace Families</span>
              </h3>
              <span className="badge badge-teal mono">{existingCustom.length}</span>
            </div>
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
                            label: "Configure",
                            onClick: () => {
                              onSavedFamily(f.family_code);
                              onClose();
                            },
                          }}
                          menuLabel={`Actions for ${f.family_code}`}
                        />
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          </div>
        )}

        <form
          id="custom-family-form"
          onSubmit={(e) => void handleSave(e)}
          style={{ display: "flex", flexDirection: "column", gap: 14 }}
        >
          <div className="form-grid">
            <div className="field">
              <label htmlFor="cf-code">Family Code</label>
              <input
                id="cf-code"
                data-testid="custom-family-code-input"
                className="input mono"
                value={familyCode}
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

                  {c.kind === "int_range" && (
                    <div style={{ display: "grid", gridTemplateColumns: "repeat(4, 1fr)", gap: 6 }}>
                      <input
                        type="number"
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
                        className="input mono num"
                        value={c.step}
                        onChange={(e) =>
                          setChars((prev) =>
                            prev.map((row) => (row.key === c.key ? { ...row, step: e.target.value } : row)),
                          )
                        }
                        placeholder="Step"
                      />
                      <input
                        type="number"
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
      </div>
    </DrawerModal>
  );
}
