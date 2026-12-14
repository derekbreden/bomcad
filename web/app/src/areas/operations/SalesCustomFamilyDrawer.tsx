import React, { useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Box, Plus, Save, Sliders, Trash2 } from "lucide-react";
import { bomcadApi } from "../../api/client";
import { DrawerModal } from "../../components/DrawerModal";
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

interface DraftAdderRow {
  key: string;
  description: string;
  characteristic: string;
  matchValue: string;
  amount: string;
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
  const queryClient = useQueryClient();
  const defaultPlant = plants[0]?.data?.plant_id ?? plants[0]?.id ?? "MAIN";

  const customFamiliesQuery = useQuery({
    queryKey: ["configurator-custom-families", tenant, company],
    queryFn: () => bomcadApi.listCustomConfiguratorFamilies(tenant, company),
    enabled: open && isLiveServerConnected,
    retry: false,
  });

  const existingCustom = useMemo(
    () => customFamiliesQuery.data?.families ?? [],
    [customFamiliesQuery.data],
  );

  const [familyCode, setFamilyCode] = useState("CUST-ASSY-01");
  const [name, setName] = useState("Custom Configurable Bracket Assembly");
  const [description, setDescription] = useState("Shop-defined configurable family with option pricing.");
  const [plant, setPlant] = useState(defaultPlant);
  const [revision, setRevision] = useState("A");
  const [currency, setCurrency] = useState("USD");
  const [basePrice, setBasePrice] = useState("250.00");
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
  const [adders, setAdders] = useState<DraftAdderRow[]>([
    {
      key: "a-1",
      description: "316L Stainless Material Upgrade",
      characteristic: "material",
      matchValue: "316L",
      amount: "140.00",
    },
  ]);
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
      const cname = c.name.trim().toLowerCase().replace(/[^a-z0-9_]/g, "_");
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

    const pricingRules: Array<Record<string, unknown>> = [];
    for (let i = 0; i < adders.length; i++) {
      const a = adders[i];
      const cname = a.characteristic.trim().toLowerCase().replace(/[^a-z0-9_]/g, "_");
      const cKind = charKindMap.get(cname);
      const amt = parseDecimal(a.amount);
      if (!cname || !cKind || amt <= 0) continue;
      let valObj: Record<string, unknown>;
      if (cKind === "bool") {
        valObj = { kind: "bool", value: a.matchValue.trim().toLowerCase() !== "false" };
      } else if (cKind === "int_range") {
        valObj = { kind: "int", value: Number.parseInt(a.matchValue, 10) || 0 };
      } else {
        valObj = { kind: "enum", value: a.matchValue.trim() };
      }
      pricingRules.push({
        kind: "option_adder",
        id: `PRC-${i + 1}`,
        description: a.description.trim() || `${cname} = ${a.matchValue}`,
        condition: {
          op: "equals",
          args: {
            characteristic: cname,
            value: valObj,
          },
        },
        amount: amt.toFixed(2),
      });
    }

    const payload: Record<string, unknown> = {
      company,
      family_code: code,
      name: name.trim(),
      description: description.trim(),
      plant: plant.trim() || defaultPlant,
      revision: revision.trim() || "A",
      active: true,
      characteristics: builtChars,
      rules: [],
      super_bom: [],
      super_routing: [],
      work_centers: {},
      pricing: {
        currency: currency.trim().toUpperCase() || "USD",
        base_price: Math.max(0, parseDecimal(basePrice)).toFixed(2),
        rules: pricingRules,
      },
      metadata: {},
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
        detail: `${builtChars.length} configurable option(s) available in the Configurator.`,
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
      width="lg"
      testId="sales-custom-family-drawer"
      title="Custom Product Families (CU50)"
      subtitle="Define your own configurable product families, selectable options, and price adders alongside built-in 3D assemblies."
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
            disabled={saving || !isLiveServerConnected || !caps.can_configure_quote}
            title={!caps.can_configure_quote ? "Your role does not have configurator authoring permission" : undefined}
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
                  </tr>
                </thead>
                <tbody>
                  {existingCustom.map((f) => (
                    <tr
                      key={f.family_code}
                      onClick={() => {
                        onSavedFamily(f.family_code);
                        onClose();
                      }}
                    >
                      <td className="mono" style={{ fontWeight: 650 }}>
                        {f.family_code}
                      </td>
                      <td>{f.name}</td>
                      <td className="mono">{f.plant || "MAIN"}</td>
                      <td className="align-right mono num">{(f.characteristics ?? []).length}</td>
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
              <label htmlFor="cf-plant">Plant</label>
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

          {/* Option Price Adders */}
          <div className="card">
            <div className="card-header">
              <h3 className="card-title" style={{ fontSize: "var(--text-sm)" }}>
                <span>Option Price Surcharges</span>
              </h3>
              <button
                type="button"
                className="btn"
                style={{ fontSize: "var(--text-xs)", padding: "2px 8px" }}
                onClick={() =>
                  setAdders((prev) => [
                    ...prev,
                    {
                      key: `a-${Date.now()}`,
                      description: "Option Upgrade",
                      characteristic: chars[0]?.name ?? "",
                      matchValue: "",
                      amount: "50.00",
                    },
                  ])
                }
              >
                <Plus size={11} />
                <span>Add Surcharge</span>
              </button>
            </div>
            <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 6 }}>
              {adders.length === 0 ? (
                <div style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                  No option surcharges added — base price applies to all combinations.
                </div>
              ) : (
                adders.map((a) => (
                  <div
                    key={a.key}
                    style={{
                      display: "grid",
                      gridTemplateColumns: "1.3fr 1fr 1fr 90px 34px",
                      gap: 6,
                    }}
                  >
                    <input
                      className="input"
                      value={a.description}
                      onChange={(e) =>
                        setAdders((prev) =>
                          prev.map((r) => (r.key === a.key ? { ...r, description: e.target.value } : r)),
                        )
                      }
                      placeholder="Surcharge label"
                    />
                    <select
                      className="select mono"
                      value={a.characteristic}
                      onChange={(e) =>
                        setAdders((prev) =>
                          prev.map((r) =>
                            r.key === a.key ? { ...r, characteristic: e.target.value } : r,
                          ),
                        )
                      }
                    >
                      {chars.map((c) => (
                        <option key={c.key} value={c.name}>
                          {c.name}
                        </option>
                      ))}
                    </select>
                    <input
                      className="input mono"
                      value={a.matchValue}
                      onChange={(e) =>
                        setAdders((prev) =>
                          prev.map((r) => (r.key === a.key ? { ...r, matchValue: e.target.value } : r)),
                        )
                      }
                      placeholder="Equals value"
                    />
                    <input
                      type="number"
                      step="0.01"
                      className="input mono num"
                      value={a.amount}
                      onChange={(e) =>
                        setAdders((prev) =>
                          prev.map((r) => (r.key === a.key ? { ...r, amount: e.target.value } : r)),
                        )
                      }
                      placeholder="+Amount"
                    />
                    <button
                      type="button"
                      className="btn btn-icon btn-ghost"
                      onClick={() => setAdders((prev) => prev.filter((r) => r.key !== a.key))}
                      aria-label="Remove surcharge"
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
