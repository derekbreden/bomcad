import React, { useEffect, useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import type { ColumnDef } from "@tanstack/react-table";
import { Archive, Database, Pencil, Plus, RotateCcw, Trash2 } from "lucide-react";
import { DataTable } from "../../components/DataTable";
import { DrawerModal } from "../../components/DrawerModal";
import { apiRequest, bomcadApi } from "../../api/client";
import { useQueryErrorToast } from "../../api/useQueryErrorToast";
import { DEMO_MASTER_ROWS } from "../../data/demoWorkspace";
import { todayIsoDate } from "../../lib/format";
import { useAppState } from "../../state/AppStateContext";
import {
  MASTER_ENTITY_KINDS,
  type ItemRecord,
  type MasterEntitySlug,
  type PlantRecord,
} from "../../types/domain";

interface OrderLineDraft {
  line_no: number;
  item_id: string;
  description: string;
  qty_ordered: string;
  unit: string;
  unit_amount: string;
  item_category: "stock" | "non_stock" | "service";
  expense_account: string;
  vendor_promise_date: string;
  requested_date: string;
  preserved?: Record<string, unknown>;
}

function createEmptyOrderLine(lineNo: number): OrderLineDraft {
  return {
    line_no: lineNo,
    item_id: "",
    description: "",
    qty_ordered: "1",
    unit: "ea",
    unit_amount: "0.00",
    item_category: "stock",
    expense_account: "",
    vendor_promise_date: "",
    requested_date: "",
  };
}

function extractOrderLinesFromRaw(
  raw: Record<string, unknown>,
  kind: "sales-orders" | "purchase-orders",
): OrderLineDraft[] {
  if (!Array.isArray(raw.lines)) return [];
  return (raw.lines as Array<Record<string, unknown>>).map((l, idx) => {
    const rawCat = String(l.item_category ?? "stock").toLowerCase();
    const itemCategory: OrderLineDraft["item_category"] =
      rawCat === "non_stock" ? "non_stock" : rawCat === "service" ? "service" : "stock";
    return {
      line_no: Number(l.line_no ?? (idx + 1) * 10),
      item_id: String(l.item_id ?? ""),
      description: String(l.description ?? ""),
      qty_ordered: String(l.qty_ordered ?? "1"),
      unit: String(l.unit ?? "ea"),
      unit_amount: String(kind === "sales-orders" ? (l.unit_price ?? "0.00") : (l.unit_cost ?? "0.00")),
      item_category: itemCategory,
      expense_account: String(l.expense_account ?? ""),
      vendor_promise_date: String(l.vendor_promise_date ?? ""),
      requested_date: String(l.requested_date ?? ""),
      preserved: l,
    };
  });
}

function buildOrderLinesPayload(
  drafts: OrderLineDraft[],
  kind: "sales-orders" | "purchase-orders",
): Array<Record<string, unknown>> {
  return drafts
    .filter((d) => d.item_id.trim().length > 0 || d.description.trim().length > 0)
    .map((d, idx) => {
      const base = d.preserved ? { ...d.preserved } : {};
      const itemId = d.item_id.trim() || `ITEM-${idx + 1}`;
      const desc = d.description.trim() || itemId;
      const lineNo = d.line_no > 0 ? d.line_no : (idx + 1) * 10;
      const qtyOrdered = decVal(d.qty_ordered, "1");
      const unit = strVal(d.unit, "ea").toLowerCase();
      const unitAmount = decVal(d.unit_amount, "0.00");

      if (kind === "sales-orders") {
        return {
          ...base,
          line_no: lineNo,
          item_id: itemId,
          description: desc,
          qty_ordered: qtyOrdered,
          qty_shipped: base.qty_shipped !== undefined ? String(base.qty_shipped) : "0",
          unit,
          unit_price: unitAmount,
          ...(d.requested_date.trim() ? { requested_date: d.requested_date.trim() } : {}),
        };
      }

      const isExpense = d.item_category === "non_stock" || d.item_category === "service";
      return {
        ...base,
        line_no: lineNo,
        item_id: itemId,
        description: desc,
        qty_ordered: qtyOrdered,
        qty_received: base.qty_received !== undefined ? String(base.qty_received) : "0",
        unit,
        unit_cost: unitAmount,
        require_mtr_cert: Boolean(base.require_mtr_cert ?? false),
        item_category: d.item_category,
        ...(isExpense && d.expense_account.trim() ? { expense_account: d.expense_account.trim() } : {}),
        ...(d.vendor_promise_date.trim() ? { vendor_promise_date: d.vendor_promise_date.trim() } : {}),
      };
    });
}

interface MasterRow {
  id: string;
  code: string;
  name: string;
  status: string;
  version: number;
  meta: string;
  rawData?: Record<string, unknown>;
}

type FieldInputKind = "text" | "number" | "decimal" | "date" | "select" | "checkbox";

interface SchemaFieldDef {
  key: string;
  label: string;
  input: FieldInputKind;
  defaultValue?: string | boolean;
  placeholder?: string;
  options?: Array<{ value: string; label: string }>;
  width?: number;
}

interface EntityFormSchema {
  codeLabel: string;
  codePlaceholder: string;
  nameLabel: string;
  namePlaceholder: string;
  extraFields: SchemaFieldDef[];
  buildCreatePayload: (ctx: {
    id: string;
    code: string;
    name: string;
    company: string;
    defaultPlant: string;
    values: Record<string, string | boolean>;
  }) => Record<string, unknown>;
  extractEditValues: (raw: Record<string, unknown>, fallbackName: string) => {
    displayName: string;
    values: Record<string, string | boolean>;
  };
  applyEditPayload: (
    existing: Record<string, unknown>,
    displayName: string,
    values: Record<string, string | boolean>,
    defaultPlant?: string,
  ) => Record<string, unknown>;
}

const UNIT_OPTIONS: Array<{ value: string; label: string }> = [
  { value: "ea", label: "ea (Each)" },
  { value: "in", label: "in (Inch)" },
  { value: "ft", label: "ft (Foot)" },
  { value: "mm", label: "mm (Millimetre)" },
  { value: "lb", label: "lb (Pound)" },
  { value: "kg", label: "kg (Kilogram)" },
  { value: "hr", label: "hr (Hour)" },
  { value: "set", label: "set (Set)" },
  { value: "pack", label: "pack (Pack)" },
  { value: "gal", label: "gal (Gallon)" },
  { value: "l", label: "l (Litre)" },
];

const ITEM_KIND_OPTIONS: Array<{ value: string; label: string }> = [
  { value: "manufactured", label: "Manufactured" },
  { value: "purchased", label: "Purchased" },
  { value: "raw_bar_stock", label: "Raw Bar Stock" },
  { value: "service", label: "Service" },
  { value: "non_inventory", label: "Non-Inventory" },
  { value: "phantom", label: "Phantom" },
];

const BUSINESS_PROFILE_OPTIONS: Array<{ value: string; label: string }> = [
  { value: "cnc_job_shop", label: "CNC Job Shop" },
  { value: "enterprise_mfg", label: "Enterprise Multi-Plant Manufacturing" },
  { value: "hardware_d2c", label: "Hardware / D2C Maker" },
  { value: "ag_farm", label: "Farm / Agriculture" },
  { value: "local_service", label: "Local Service" },
  { value: "smb_general", label: "General SMB" },
];

const DEPR_METHOD_OPTIONS: Array<{ value: string; label: string }> = [
  { value: "macrs7", label: "MACRS 7-Year" },
  { value: "macrs5", label: "MACRS 5-Year" },
  { value: "macrs10", label: "MACRS 10-Year" },
  { value: "macrs15", label: "MACRS 15-Year" },
  { value: "macrs20", label: "MACRS 20-Year" },
  { value: "straight_line", label: "Straight Line" },
  { value: "section179", label: "Section 179" },
];

function strVal(v: string | boolean | undefined, fallback = ""): string {
  if (typeof v === "string") {
    const t = v.trim();
    return t.length > 0 ? t : fallback;
  }
  return fallback;
}

function decVal(v: string | boolean | undefined, fallback: string): string {
  if (typeof v === "string") {
    const cleaned = v.trim().replace(/[$,\s]/g, "");
    if (cleaned.length > 0 && !Number.isNaN(Number(cleaned))) {
      return cleaned;
    }
  }
  return fallback;
}

function intVal(v: string | boolean | undefined, fallback: number): number {
  if (typeof v === "string") {
    const parsed = Number.parseInt(v.trim(), 10);
    if (Number.isFinite(parsed) && parsed >= 0) return parsed;
  }
  return fallback;
}

function boolVal(v: string | boolean | undefined, fallback = false): boolean {
  return typeof v === "boolean" ? v : fallback;
}

function optStr(v: string | boolean | undefined): string | undefined {
  if (typeof v !== "string") return undefined;
  const t = v.trim();
  return t.length > 0 ? t : undefined;
}

/**
 * C5 Canonical Schema Registry pinned 1:1 to `crates/master/src/types.rs` across all 21 `EntityKind`s.
 */
const ENTITY_FORM_SCHEMA: Record<MasterEntitySlug, EntityFormSchema> = {
  companies: {
    codeLabel: "Company Code",
    codePlaceholder: "US02",
    nameLabel: "Legal Name",
    namePlaceholder: "Acme Manufacturing LLC",
    extraFields: [
      { key: "business_profile", label: "Profile", input: "select", defaultValue: "cnc_job_shop", options: BUSINESS_PROFILE_OPTIONS, width: 175 },
      { key: "base_currency", label: "Currency", input: "text", defaultValue: "USD", placeholder: "USD", width: 88 },
      { key: "fiscal_year_start_month", label: "FY Start Mo", input: "number", defaultValue: "1", width: 92 },
      { key: "country_iso2", label: "Country", input: "text", defaultValue: "US", placeholder: "US", width: 80 },
    ],
    buildCreatePayload: ({ code, name, values }) => ({
      company_code: code,
      legal_name: name,
      business_profile: strVal(values.business_profile, "cnc_job_shop"),
      base_currency: strVal(values.base_currency, "USD").toUpperCase(),
      fiscal_year_start_month: Math.min(12, Math.max(1, intVal(values.fiscal_year_start_month, 1))),
      country_iso2: strVal(values.country_iso2, "US").toUpperCase(),
    }),
    extractEditValues: (raw, fallbackName) => ({
      displayName: String(raw.legal_name ?? fallbackName),
      values: {
        business_profile: String(raw.business_profile ?? "cnc_job_shop"),
        base_currency: String(raw.base_currency ?? "USD"),
        fiscal_year_start_month: String(raw.fiscal_year_start_month ?? 1),
        country_iso2: String(raw.country_iso2 ?? "US"),
      },
    }),
    applyEditPayload: (existing, displayName, values) => ({
      ...existing,
      legal_name: displayName,
      business_profile: strVal(values.business_profile, String(existing.business_profile ?? "cnc_job_shop")),
      base_currency: strVal(values.base_currency, String(existing.base_currency ?? "USD")).toUpperCase(),
      fiscal_year_start_month: Math.min(12, Math.max(1, intVal(values.fiscal_year_start_month, 1))),
      country_iso2: strVal(values.country_iso2, String(existing.country_iso2 ?? "US")).toUpperCase(),
    }),
  },

  plants: {
    codeLabel: "Plant ID",
    codePlaceholder: "US01-02",
    nameLabel: "Plant Name",
    namePlaceholder: "Omaha Precision Plant",
    extraFields: [
      { key: "country_iso2", label: "Country", input: "text", defaultValue: "US", width: 80 },
      { key: "timezone", label: "Timezone", input: "text", defaultValue: "America/Chicago", width: 165 },
      { key: "calendar_code", label: "Calendar", input: "text", defaultValue: "US_STD", width: 110 },
    ],
    buildCreatePayload: ({ code, name, company, values }) => ({
      plant_id: code,
      company,
      name,
      country_iso2: strVal(values.country_iso2, "US").toUpperCase(),
      timezone: strVal(values.timezone, "America/Chicago"),
      calendar_code: strVal(values.calendar_code, "US_STD"),
    }),
    extractEditValues: (raw, fallbackName) => ({
      displayName: String(raw.name ?? fallbackName),
      values: {
        country_iso2: String(raw.country_iso2 ?? "US"),
        timezone: String(raw.timezone ?? "America/Chicago"),
        calendar_code: String(raw.calendar_code ?? "US_STD"),
      },
    }),
    applyEditPayload: (existing, displayName, values) => ({
      ...existing,
      name: displayName,
      country_iso2: strVal(values.country_iso2, String(existing.country_iso2 ?? "US")).toUpperCase(),
      timezone: strVal(values.timezone, String(existing.timezone ?? "America/Chicago")),
      calendar_code: strVal(values.calendar_code, String(existing.calendar_code ?? "US_STD")),
    }),
  },

  bins: {
    codeLabel: "Bin ID",
    codePlaceholder: "BIN-A01",
    nameLabel: "Bin Code",
    namePlaceholder: "RACK-A-01",
    extraFields: [
      { key: "plant_id", label: "Plant ID", input: "text", placeholder: "Default plant", width: 120 },
      { key: "sloc", label: "Storage Loc", input: "text", defaultValue: "RAW", width: 105 },
      { key: "zone", label: "Zone", input: "text", defaultValue: "A", width: 85 },
      {
        key: "abc_class",
        label: "ABC",
        input: "select",
        defaultValue: "A",
        options: [
          { value: "A", label: "A" },
          { value: "B", label: "B" },
          { value: "C", label: "C" },
        ],
        width: 78,
      },
    ],
    buildCreatePayload: ({ id, name, company, defaultPlant, values }) => ({
      id,
      company,
      plant_id: strVal(values.plant_id, defaultPlant),
      sloc: strVal(values.sloc, "RAW"),
      zone: strVal(values.zone, ""),
      bin_code: name,
      abc_class: strVal(values.abc_class, "A"),
      active: true,
    }),
    extractEditValues: (raw, fallbackName) => ({
      displayName: String(raw.bin_code ?? fallbackName),
      values: {
        plant_id: String(raw.plant_id ?? ""),
        sloc: String(raw.sloc ?? "RAW"),
        zone: String(raw.zone ?? ""),
        abc_class: String(raw.abc_class ?? "A"),
      },
    }),
    applyEditPayload: (existing, displayName, values) => ({
      ...existing,
      bin_code: displayName,
      plant_id: strVal(values.plant_id, String(existing.plant_id ?? "")),
      sloc: strVal(values.sloc, String(existing.sloc ?? "RAW")),
      zone: strVal(values.zone, ""),
      abc_class: strVal(values.abc_class, "A"),
    }),
  },

  customers: {
    codeLabel: "Customer ID / Code",
    codePlaceholder: "CUST-010",
    nameLabel: "Customer Name",
    namePlaceholder: "AeroDynamics Systems Inc.",
    extraFields: [
      { key: "email", label: "Email", input: "text", placeholder: "ap@customer.com", width: 175 },
      { key: "phone", label: "Phone", input: "text", placeholder: "555-0100", width: 120 },
      { key: "payment_terms_days", label: "Net Days", input: "number", defaultValue: "30", width: 86 },
      { key: "tax_exempt", label: "Tax Exempt", input: "checkbox", defaultValue: false },
    ],
    buildCreatePayload: ({ id, code, name, company, values }) => ({
      id,
      company,
      code,
      name,
      ...(optStr(values.email) ? { email: optStr(values.email) } : {}),
      ...(optStr(values.phone) ? { phone: optStr(values.phone) } : {}),
      payment_terms_days: intVal(values.payment_terms_days, 30),
      tax_exempt: boolVal(values.tax_exempt, false),
    }),
    extractEditValues: (raw, fallbackName) => ({
      displayName: String(raw.name ?? fallbackName),
      values: {
        email: String(raw.email ?? ""),
        phone: String(raw.phone ?? ""),
        payment_terms_days: String(raw.payment_terms_days ?? 30),
        tax_exempt: Boolean(raw.tax_exempt),
      },
    }),
    applyEditPayload: (existing, displayName, values) => ({
      ...existing,
      name: displayName,
      email: optStr(values.email),
      phone: optStr(values.phone),
      payment_terms_days: intVal(values.payment_terms_days, 30),
      tax_exempt: boolVal(values.tax_exempt, false),
    }),
  },

  vendors: {
    codeLabel: "Vendor ID / Code",
    codePlaceholder: "VEND-010",
    nameLabel: "Vendor Name",
    namePlaceholder: "Ryerson Metals Supply",
    extraFields: [
      { key: "currency", label: "Currency", input: "text", defaultValue: "USD", width: 84 },
      { key: "payment_terms_days", label: "Net Days", input: "number", defaultValue: "30", width: 84 },
      { key: "tax_id_tin", label: "TIN / EIN", input: "text", placeholder: "XX-XXXXXXX", width: 125 },
      {
        key: "form_1099_type",
        label: "1099 Form",
        input: "select",
        defaultValue: "none",
        options: [
          { value: "none", label: "None" },
          { value: "nec", label: "1099-NEC" },
          { value: "misc_rent", label: "1099-MISC Rent" },
        ],
        width: 125,
      },
      { key: "track_1099", label: "Track 1099", input: "checkbox", defaultValue: false },
      { key: "is_subcontractor", label: "Subcontractor", input: "checkbox", defaultValue: false },
    ],
    buildCreatePayload: ({ id, code, name, company, values }) => {
      const track1099 = boolVal(values.track_1099, false);
      const form1099 = strVal(values.form_1099_type, track1099 ? "nec" : "none");
      return {
        id,
        company,
        code,
        name,
        currency: strVal(values.currency, "USD").toUpperCase(),
        payment_terms_days: intVal(values.payment_terms_days, 30),
        ...(optStr(values.tax_id_tin) ? { tax_id_tin: optStr(values.tax_id_tin) } : {}),
        track_1099: track1099 || form1099 !== "none",
        form_1099_type: form1099,
        is_subcontractor: boolVal(values.is_subcontractor, false),
      };
    },
    extractEditValues: (raw, fallbackName) => ({
      displayName: String(raw.name ?? fallbackName),
      values: {
        currency: String(raw.currency ?? "USD"),
        payment_terms_days: String(raw.payment_terms_days ?? 30),
        tax_id_tin: String(raw.tax_id_tin ?? ""),
        form_1099_type: String(raw.form_1099_type ?? "none"),
        track_1099: Boolean(raw.track_1099),
        is_subcontractor: Boolean(raw.is_subcontractor),
      },
    }),
    applyEditPayload: (existing, displayName, values) => ({
      ...existing,
      name: displayName,
      currency: strVal(values.currency, String(existing.currency ?? "USD")).toUpperCase(),
      payment_terms_days: intVal(values.payment_terms_days, 30),
      tax_id_tin: optStr(values.tax_id_tin),
      track_1099: boolVal(values.track_1099, false),
      form_1099_type: strVal(values.form_1099_type, "none"),
      is_subcontractor: boolVal(values.is_subcontractor, false),
    }),
  },

  items: {
    codeLabel: "Part ID / SKU",
    codePlaceholder: "PRT-MNT-401",
    nameLabel: "Part Name",
    namePlaceholder: "Pump Housing Manifold",
    extraFields: [
      { key: "kind", label: "Item Kind", input: "select", defaultValue: "manufactured", options: ITEM_KIND_OPTIONS, width: 145 },
      { key: "base_unit", label: "Base UOM", input: "select", defaultValue: "ea", options: UNIT_OPTIONS, width: 120 },
      { key: "standard_unit_cost_6dp", label: "Std Cost (6dp)", input: "decimal", defaultValue: "0.000000", width: 118 },
      { key: "default_sell_price", label: "Sell Price", input: "decimal", defaultValue: "0.00", width: 105 },
      {
        key: "mrp_lot_sizing",
        label: "Lot Sizing",
        input: "select",
        defaultValue: "EX",
        options: [
          { value: "EX", label: "EX (Lot-for-Lot)" },
          { value: "FX", label: "FX (Fixed)" },
          { value: "HB", label: "HB (Replenish Max)" },
          { value: "WB", label: "WB (Weekly)" },
          { value: "MB", label: "MB (Monthly)" },
          { value: "PK", label: "PK (Pack)" },
        ],
        width: 138,
      },
      { key: "mrp_lead_time_days", label: "Lead Days", input: "number", defaultValue: "5", width: 88 },
      { key: "mrp_safety_stock", label: "Safety Stock", input: "decimal", defaultValue: "0", width: 96 },
    ],
    buildCreatePayload: ({ id, code, name, company, defaultPlant, values }) => ({
      id,
      company,
      sku: code,
      name,
      kind: strVal(values.kind, "manufactured"),
      base_unit: strVal(values.base_unit, "ea").toLowerCase(),
      standard_unit_cost_6dp: decVal(values.standard_unit_cost_6dp, "0.000000"),
      default_sell_price: decVal(values.default_sell_price, "0.00"),
      plant_mrp: {
        [defaultPlant]: {
          mrp_type: "PD",
          mrp_controller: "001",
          lot_sizing: strVal(values.mrp_lot_sizing, "EX"),
          safety_stock: decVal(values.mrp_safety_stock, "0"),
          lead_time_days: intVal(values.mrp_lead_time_days, 5),
          assembly_scrap_pct: "0",
          special_procurement: "none",
        },
      },
    }),
    extractEditValues: (raw, fallbackName) => {
      const mrpMap = (raw.plant_mrp && typeof raw.plant_mrp === "object"
        ? (raw.plant_mrp as Record<string, Record<string, unknown>>)
        : {}) as Record<string, Record<string, unknown>>;
      const firstPlantKey = Object.keys(mrpMap)[0];
      const firstMrp = firstPlantKey ? mrpMap[firstPlantKey] : undefined;
      return {
        displayName: String(raw.name ?? fallbackName),
        values: {
          kind: String(raw.kind ?? "manufactured"),
          base_unit: String(raw.base_unit ?? "ea"),
          standard_unit_cost_6dp: String(raw.standard_unit_cost_6dp ?? "0.000000"),
          default_sell_price: String(raw.default_sell_price ?? "0.00"),
          mrp_lot_sizing: String(firstMrp?.lot_sizing ?? "EX"),
          mrp_lead_time_days: String(firstMrp?.lead_time_days ?? 5),
          mrp_safety_stock: String(firstMrp?.safety_stock ?? "0"),
        },
      };
    },
    applyEditPayload: (existing, displayName, values, defaultPlant) => {
      const existingMrp =
        existing.plant_mrp && typeof existing.plant_mrp === "object"
          ? { ...(existing.plant_mrp as Record<string, Record<string, unknown>>) }
          : {};
      const targetPlantKey = Object.keys(existingMrp)[0] ?? (defaultPlant || "P100");
      const basePlantMrp = existingMrp[targetPlantKey] ?? {
        mrp_type: "PD",
        mrp_controller: "001",
        assembly_scrap_pct: "0",
        special_procurement: "none",
      };
      existingMrp[targetPlantKey] = {
        ...basePlantMrp,
        lot_sizing: strVal(values.mrp_lot_sizing, "EX"),
        lead_time_days: intVal(values.mrp_lead_time_days, 5),
        safety_stock: decVal(values.mrp_safety_stock, "0"),
      };
      return {
        ...existing,
        name: displayName,
        kind: strVal(values.kind, String(existing.kind ?? "manufactured")),
        base_unit: strVal(values.base_unit, String(existing.base_unit ?? "ea")).toLowerCase(),
        standard_unit_cost_6dp: decVal(values.standard_unit_cost_6dp, "0.000000"),
        default_sell_price: decVal(values.default_sell_price, "0.00"),
        plant_mrp: existingMrp,
      };
    },
  },

  "service-items": {
    codeLabel: "Service ID / Code",
    codePlaceholder: "SVC-MOW-STD",
    nameLabel: "Service Name",
    namePlaceholder: "Weekly Turf Maintenance",
    extraFields: [
      {
        key: "rate_kind",
        label: "Rate Kind",
        input: "select",
        defaultValue: "flat",
        options: [
          { value: "flat", label: "Flat" },
          { value: "hourly", label: "Hourly" },
          { value: "per_unit", label: "Per Unit" },
        ],
        width: 112,
      },
      { key: "rate", label: "Rate", input: "decimal", defaultValue: "75.00", width: 96 },
      { key: "unit", label: "Unit", input: "select", defaultValue: "ea", options: UNIT_OPTIONS, width: 112 },
      { key: "taxable_by_default", label: "Taxable", input: "checkbox", defaultValue: true },
    ],
    buildCreatePayload: ({ id, code, name, company, values }) => ({
      id,
      company,
      code,
      name,
      rate_kind: strVal(values.rate_kind, "flat"),
      rate: decVal(values.rate, "75.00"),
      unit: strVal(values.unit, "ea").toLowerCase(),
      taxable_by_default: boolVal(values.taxable_by_default, true),
    }),
    extractEditValues: (raw, fallbackName) => ({
      displayName: String(raw.name ?? fallbackName),
      values: {
        rate_kind: String(raw.rate_kind ?? "flat"),
        rate: String(raw.rate ?? "75.00"),
        unit: String(raw.unit ?? "ea"),
        taxable_by_default: Boolean(raw.taxable_by_default),
      },
    }),
    applyEditPayload: (existing, displayName, values) => ({
      ...existing,
      name: displayName,
      rate_kind: strVal(values.rate_kind, "flat"),
      rate: decVal(values.rate, "75.00"),
      unit: strVal(values.unit, "ea").toLowerCase(),
      taxable_by_default: boolVal(values.taxable_by_default, false),
    }),
  },

  boms: {
    codeLabel: "BOM ID",
    codePlaceholder: "BOM-401-A",
    nameLabel: "Parent Item ID",
    namePlaceholder: "PRT-MNT-401",
    extraFields: [
      { key: "plant_id", label: "Plant ID", input: "text", placeholder: "Default plant", width: 115 },
      { key: "revision", label: "Rev", input: "text", defaultValue: "A", width: 68 },
      { key: "base_qty", label: "Base Qty", input: "decimal", defaultValue: "1", width: 88 },
      { key: "component_item_id", label: "Component ID", input: "text", placeholder: "Optional line", width: 130 },
      { key: "qty_per", label: "Qty Per", input: "decimal", defaultValue: "1", width: 80 },
      { key: "line_unit", label: "Line UOM", input: "select", defaultValue: "ea", options: UNIT_OPTIONS, width: 108 },
      { key: "component_scrap_pct", label: "Scrap %", input: "decimal", defaultValue: "0", width: 80 },
    ],
    buildCreatePayload: ({ id, name, company, defaultPlant, values }) => {
      const comp = optStr(values.component_item_id);
      return {
        id,
        company,
        plant_id: strVal(values.plant_id, defaultPlant),
        parent_item_id: name,
        revision: strVal(values.revision, "A"),
        alt_bom: "01",
        base_qty: decVal(values.base_qty, "1"),
        lines: comp
          ? [
              {
                component_item_id: comp,
                qty_per: decVal(values.qty_per, "1"),
                unit: strVal(values.line_unit, "ea").toLowerCase(),
                component_scrap_pct: decVal(values.component_scrap_pct, "0"),
                is_phantom: false,
              },
            ]
          : [],
      };
    },
    extractEditValues: (raw, fallbackName) => ({
      displayName: String(raw.parent_item_id ?? fallbackName),
      values: {
        plant_id: String(raw.plant_id ?? ""),
        revision: String(raw.revision ?? "A"),
        base_qty: String(raw.base_qty ?? "1"),
      },
    }),
    applyEditPayload: (existing, displayName, values) => ({
      ...existing,
      parent_item_id: displayName,
      plant_id: strVal(values.plant_id, String(existing.plant_id ?? "")),
      revision: strVal(values.revision, String(existing.revision ?? "A")),
      base_qty: decVal(values.base_qty, String(existing.base_qty ?? "1")),
    }),
  },

  routings: {
    codeLabel: "Routing ID",
    codePlaceholder: "RT-401-A",
    nameLabel: "Item ID",
    namePlaceholder: "PRT-MNT-401",
    extraFields: [
      { key: "plant_id", label: "Plant ID", input: "text", placeholder: "Default plant", width: 112 },
      { key: "revision", label: "Rev", input: "text", defaultValue: "A", width: 66 },
      { key: "op_seq", label: "Op Seq", input: "number", defaultValue: "10", width: 78 },
      { key: "op_name", label: "Op Name", input: "text", defaultValue: "CNC Mill Op 10", width: 145 },
      { key: "op_work_center_id", label: "Work Center", input: "text", placeholder: "WC-HAAS-VF4", width: 122 },
      { key: "setup_minutes", label: "Setup (min)", input: "decimal", defaultValue: "15", width: 92 },
      { key: "run_minutes_per_unit", label: "Run/ea (min)", input: "decimal", defaultValue: "5", width: 96 },
    ],
    buildCreatePayload: ({ id, name, company, defaultPlant, values }) => {
      const wc = optStr(values.op_work_center_id);
      return {
        id,
        company,
        plant_id: strVal(values.plant_id, defaultPlant),
        item_id: name,
        revision: strVal(values.revision, "A"),
        ops: wc
          ? [
              {
                op_seq: intVal(values.op_seq, 10),
                name: strVal(values.op_name, "Machining Op 10"),
                work_center_id: wc,
                setup_minutes: decVal(values.setup_minutes, "15"),
                run_minutes_per_unit: decVal(values.run_minutes_per_unit, "5"),
                is_outside_process: false,
              },
            ]
          : [],
      };
    },
    extractEditValues: (raw, fallbackName) => ({
      displayName: String(raw.item_id ?? fallbackName),
      values: {
        plant_id: String(raw.plant_id ?? ""),
        revision: String(raw.revision ?? "A"),
      },
    }),
    applyEditPayload: (existing, displayName, values) => ({
      ...existing,
      item_id: displayName,
      plant_id: strVal(values.plant_id, String(existing.plant_id ?? "")),
      revision: strVal(values.revision, String(existing.revision ?? "A")),
    }),
  },

  "work-centers": {
    codeLabel: "Work Center ID",
    codePlaceholder: "WC-HAAS-VF2",
    nameLabel: "Work Center Name",
    namePlaceholder: "Haas VF-2SS Vertical Mill",
    extraFields: [
      { key: "plant_id", label: "Plant ID", input: "text", placeholder: "Default plant", width: 115 },
      { key: "daily_capacity_minutes", label: "Cap (min/d)", input: "number", defaultValue: "480", width: 96 },
      { key: "shifts_per_day", label: "Shifts", input: "number", defaultValue: "1", width: 72 },
      { key: "labor_rate_per_hr", label: "Labor $/hr", input: "decimal", defaultValue: "65.00", width: 96 },
      { key: "machine_overhead_rate_per_hr", label: "Mach $/hr", input: "decimal", defaultValue: "45.00", width: 96 },
      { key: "alternate_wc_id", label: "Alt WC", input: "text", placeholder: "Optional", width: 110 },
    ],
    buildCreatePayload: ({ id, code, name, company, defaultPlant, values }) => ({
      id,
      company,
      plant_id: strVal(values.plant_id, defaultPlant),
      code,
      name,
      daily_capacity_minutes: Math.max(1, intVal(values.daily_capacity_minutes, 480)),
      shifts_per_day: Math.max(1, Math.min(3, intVal(values.shifts_per_day, 1))),
      labor_rate_per_hr: decVal(values.labor_rate_per_hr, "65.00"),
      machine_overhead_rate_per_hr: decVal(values.machine_overhead_rate_per_hr, "45.00"),
      ...(optStr(values.alternate_wc_id) ? { alternate_wc_id: optStr(values.alternate_wc_id) } : {}),
    }),
    extractEditValues: (raw, fallbackName) => ({
      displayName: String(raw.name ?? fallbackName),
      values: {
        plant_id: String(raw.plant_id ?? ""),
        daily_capacity_minutes: String(raw.daily_capacity_minutes ?? 480),
        shifts_per_day: String(raw.shifts_per_day ?? 1),
        labor_rate_per_hr: String(raw.labor_rate_per_hr ?? "65.00"),
        machine_overhead_rate_per_hr: String(raw.machine_overhead_rate_per_hr ?? "45.00"),
        alternate_wc_id: String(raw.alternate_wc_id ?? ""),
      },
    }),
    applyEditPayload: (existing, displayName, values) => ({
      ...existing,
      name: displayName,
      plant_id: strVal(values.plant_id, String(existing.plant_id ?? "")),
      daily_capacity_minutes: Math.max(1, intVal(values.daily_capacity_minutes, 480)),
      shifts_per_day: Math.max(1, Math.min(3, intVal(values.shifts_per_day, 1))),
      labor_rate_per_hr: decVal(values.labor_rate_per_hr, "65.00"),
      machine_overhead_rate_per_hr: decVal(values.machine_overhead_rate_per_hr, "45.00"),
      alternate_wc_id: optStr(values.alternate_wc_id),
    }),
  },

  "sales-orders": {
    codeLabel: "Sales Order ID",
    codePlaceholder: "SO-2026-200",
    nameLabel: "Customer ID",
    namePlaceholder: "CUST-AERO-01",
    extraFields: [
      { key: "plant_id", label: "Plant ID", input: "text", placeholder: "Default plant", width: 115 },
      { key: "order_date", label: "Order Date", input: "date", width: 138 },
      { key: "currency", label: "Currency", input: "text", defaultValue: "USD", width: 84 },
      { key: "customer_po", label: "Customer PO", input: "text", placeholder: "Optional", width: 120 },
    ],
    buildCreatePayload: ({ id, name, company, defaultPlant, values }) => ({
      id,
      company,
      plant_id: strVal(values.plant_id, defaultPlant),
      customer_id: name,
      order_date: strVal(values.order_date, todayIsoDate()),
      currency: strVal(values.currency, "USD").toUpperCase(),
      ...(optStr(values.customer_po) ? { customer_po: optStr(values.customer_po) } : {}),
      status: "confirmed",
      lines: [],
    }),
    extractEditValues: (raw, fallbackName) => ({
      displayName: String(raw.customer_id ?? fallbackName),
      values: {
        plant_id: String(raw.plant_id ?? ""),
        order_date: String(raw.order_date ?? todayIsoDate()),
        currency: String(raw.currency ?? "USD"),
        customer_po: String(raw.customer_po ?? ""),
      },
    }),
    applyEditPayload: (existing, displayName, values) => ({
      ...existing,
      customer_id: displayName,
      plant_id: strVal(values.plant_id, String(existing.plant_id ?? "")),
      order_date: strVal(values.order_date, String(existing.order_date ?? todayIsoDate())),
      currency: strVal(values.currency, String(existing.currency ?? "USD")).toUpperCase(),
      customer_po: optStr(values.customer_po),
    }),
  },

  quotes: {
    codeLabel: "Quote ID",
    codePlaceholder: "QT-2026-101",
    nameLabel: "Quote Title",
    namePlaceholder: "CNC Manifold Prototype Lot",
    extraFields: [
      { key: "customer_id", label: "Customer ID", input: "text", defaultValue: "CUST-001", width: 130 },
      { key: "quote_date", label: "Quote Date", input: "date", width: 138 },
      {
        key: "mode",
        label: "Mode",
        input: "select",
        defaultValue: "mutually_exclusive_qty_breaks",
        options: [
          { value: "standard_lines", label: "Standard Lines" },
          { value: "mutually_exclusive_qty_breaks", label: "Qty Break Matrix" },
        ],
        width: 150,
      },
    ],
    buildCreatePayload: ({ id, name, company, values }) => ({
      id,
      company,
      customer_id: strVal(values.customer_id, "CUST-001"),
      quote_date: strVal(values.quote_date, todayIsoDate()),
      title: name,
      mode: strVal(values.mode, "standard_lines"),
      status: "draft",
    }),
    extractEditValues: (raw, fallbackName) => ({
      displayName: String(raw.title ?? fallbackName),
      values: {
        customer_id: String(raw.customer_id ?? "CUST-001"),
        quote_date: String(raw.quote_date ?? todayIsoDate()),
        mode: String(raw.mode ?? "standard_lines"),
      },
    }),
    applyEditPayload: (existing, displayName, values) => ({
      ...existing,
      title: displayName,
      customer_id: strVal(values.customer_id, String(existing.customer_id ?? "CUST-001")),
      quote_date: strVal(values.quote_date, String(existing.quote_date ?? todayIsoDate())),
      mode: strVal(values.mode, String(existing.mode ?? "standard_lines")),
    }),
  },

  "work-orders": {
    codeLabel: "Work Order ID",
    codePlaceholder: "WO-9001",
    nameLabel: "Item / Part ID",
    namePlaceholder: "PRT-MNT-401",
    extraFields: [
      { key: "plant_id", label: "Plant ID", input: "text", placeholder: "Default plant", width: 112 },
      { key: "revision", label: "Rev", input: "text", defaultValue: "A", width: 66 },
      { key: "qty_ordered", label: "Qty Ordered", input: "decimal", defaultValue: "10", width: 98 },
      { key: "start_date", label: "Start Date", input: "date", width: 136 },
      { key: "due_date", label: "Due Date", input: "date", width: 136 },
    ],
    buildCreatePayload: ({ id, name, company, defaultPlant, values }) => ({
      id,
      company,
      plant_id: strVal(values.plant_id, defaultPlant),
      item_id: name,
      revision: strVal(values.revision, "A"),
      qty_ordered: decVal(values.qty_ordered, "10"),
      start_date: strVal(values.start_date, todayIsoDate()),
      due_date: strVal(values.due_date, todayIsoDate()),
      status: "released",
    }),
    extractEditValues: (raw, fallbackName) => ({
      displayName: String(raw.item_id ?? fallbackName),
      values: {
        plant_id: String(raw.plant_id ?? ""),
        revision: String(raw.revision ?? "A"),
        qty_ordered: String(raw.qty_ordered ?? "10"),
        start_date: String(raw.start_date ?? todayIsoDate()),
        due_date: String(raw.due_date ?? todayIsoDate()),
      },
    }),
    applyEditPayload: (existing, displayName, values) => ({
      ...existing,
      item_id: displayName,
      plant_id: strVal(values.plant_id, String(existing.plant_id ?? "")),
      revision: strVal(values.revision, String(existing.revision ?? "A")),
      qty_ordered: decVal(values.qty_ordered, String(existing.qty_ordered ?? "10")),
      start_date: strVal(values.start_date, String(existing.start_date ?? todayIsoDate())),
      due_date: strVal(values.due_date, String(existing.due_date ?? todayIsoDate())),
    }),
  },

  "purchase-orders": {
    codeLabel: "PO ID",
    codePlaceholder: "PO-4501",
    nameLabel: "Vendor ID",
    namePlaceholder: "VEND-RYERSON",
    extraFields: [
      { key: "plant_id", label: "Plant ID", input: "text", placeholder: "Default plant", width: 115 },
      { key: "order_date", label: "Order Date", input: "date", width: 138 },
      { key: "currency", label: "Currency", input: "text", defaultValue: "USD", width: 84 },
      { key: "is_subcontract", label: "Subcontract", input: "checkbox", defaultValue: false },
    ],
    buildCreatePayload: ({ id, name, company, defaultPlant, values }) => ({
      id,
      company,
      plant_id: strVal(values.plant_id, defaultPlant),
      vendor_id: name,
      order_date: strVal(values.order_date, todayIsoDate()),
      currency: strVal(values.currency, "USD").toUpperCase(),
      is_subcontract: boolVal(values.is_subcontract, false),
      status: "issued",
      lines: [],
    }),
    extractEditValues: (raw, fallbackName) => ({
      displayName: String(raw.vendor_id ?? fallbackName),
      values: {
        plant_id: String(raw.plant_id ?? ""),
        order_date: String(raw.order_date ?? todayIsoDate()),
        currency: String(raw.currency ?? "USD"),
        is_subcontract: Boolean(raw.is_subcontract),
      },
    }),
    applyEditPayload: (existing, displayName, values) => ({
      ...existing,
      vendor_id: displayName,
      plant_id: strVal(values.plant_id, String(existing.plant_id ?? "")),
      order_date: strVal(values.order_date, String(existing.order_date ?? todayIsoDate())),
      currency: strVal(values.currency, String(existing.currency ?? "USD")).toUpperCase(),
      is_subcontract: boolVal(values.is_subcontract, false),
    }),
  },

  requisitions: {
    codeLabel: "Requisition ID",
    codePlaceholder: "PR-2026-01",
    nameLabel: "Item ID",
    namePlaceholder: "RAW-AL6061-4X2",
    extraFields: [
      { key: "plant_id", label: "Plant ID", input: "text", placeholder: "Default plant", width: 115 },
      { key: "qty", label: "Qty", input: "decimal", defaultValue: "10", width: 88 },
      { key: "unit", label: "Unit", input: "select", defaultValue: "ea", options: UNIT_OPTIONS, width: 110 },
      { key: "needed_date", label: "Needed Date", input: "date", width: 138 },
      { key: "preferred_vendor_id", label: "Pref Vendor", input: "text", placeholder: "Optional", width: 120 },
    ],
    buildCreatePayload: ({ id, name, company, defaultPlant, values }) => ({
      id,
      company,
      plant_id: strVal(values.plant_id, defaultPlant),
      item_id: name,
      qty: decVal(values.qty, "10"),
      unit: strVal(values.unit, "ea").toLowerCase(),
      needed_date: strVal(values.needed_date, todayIsoDate()),
      ...(optStr(values.preferred_vendor_id)
        ? { preferred_vendor_id: optStr(values.preferred_vendor_id) }
        : {}),
      status: "open",
    }),
    extractEditValues: (raw, fallbackName) => ({
      displayName: String(raw.item_id ?? fallbackName),
      values: {
        plant_id: String(raw.plant_id ?? ""),
        qty: String(raw.qty ?? "10"),
        unit: String(raw.unit ?? "ea"),
        needed_date: String(raw.needed_date ?? todayIsoDate()),
        preferred_vendor_id: String(raw.preferred_vendor_id ?? ""),
      },
    }),
    applyEditPayload: (existing, displayName, values) => ({
      ...existing,
      item_id: displayName,
      plant_id: strVal(values.plant_id, String(existing.plant_id ?? "")),
      qty: decVal(values.qty, String(existing.qty ?? "10")),
      unit: strVal(values.unit, String(existing.unit ?? "ea")).toLowerCase(),
      needed_date: strVal(values.needed_date, String(existing.needed_date ?? todayIsoDate())),
      preferred_vendor_id: optStr(values.preferred_vendor_id),
    }),
  },

  "planned-orders": {
    codeLabel: "Planned Order ID",
    codePlaceholder: "PLO-5100",
    nameLabel: "Part ID",
    namePlaceholder: "PRT-MNT-401",
    extraFields: [
      { key: "plant_id", label: "Plant ID", input: "text", placeholder: "Default plant", width: 112 },
      {
        key: "kind",
        label: "Order Kind",
        input: "select",
        defaultValue: "make",
        options: [
          { value: "make", label: "Make" },
          { value: "buy", label: "Buy" },
          { value: "subcontract", label: "Subcontract" },
          { value: "transfer", label: "Transfer (STO)" },
        ],
        width: 126,
      },
      { key: "qty", label: "Qty", input: "decimal", defaultValue: "25", width: 88 },
      { key: "start_date", label: "Start Date", input: "date", width: 136 },
      { key: "due_date", label: "Due Date", input: "date", width: 136 },
    ],
    buildCreatePayload: ({ id, name, company, defaultPlant, values }) => ({
      id,
      company,
      plant_id: strVal(values.plant_id, defaultPlant),
      part_id: name,
      kind: strVal(values.kind, "make"),
      qty: decVal(values.qty, "25"),
      start_date: strVal(values.start_date, todayIsoDate()),
      due_date: strVal(values.due_date, todayIsoDate()),
      firmed: false,
      status: "planned",
    }),
    extractEditValues: (raw, fallbackName) => ({
      displayName: String(raw.part_id ?? fallbackName),
      values: {
        plant_id: String(raw.plant_id ?? ""),
        kind: String(raw.kind ?? "make"),
        qty: String(raw.qty ?? "25"),
        start_date: String(raw.start_date ?? todayIsoDate()),
        due_date: String(raw.due_date ?? todayIsoDate()),
      },
    }),
    applyEditPayload: (existing, displayName, values) => ({
      ...existing,
      part_id: displayName,
      plant_id: strVal(values.plant_id, String(existing.plant_id ?? "")),
      kind: strVal(values.kind, String(existing.kind ?? "make")),
      qty: decVal(values.qty, String(existing.qty ?? "25")),
      start_date: strVal(values.start_date, String(existing.start_date ?? todayIsoDate())),
      due_date: strVal(values.due_date, String(existing.due_date ?? todayIsoDate())),
    }),
  },

  "fixed-assets": {
    codeLabel: "Asset ID / Tag",
    codePlaceholder: "FA-CNC-01",
    nameLabel: "Asset Name",
    namePlaceholder: "Haas VF-4SS 5-Axis VMC",
    extraFields: [
      { key: "category", label: "Category", input: "text", defaultValue: "Machinery & Equipment", width: 155 },
      { key: "in_service_date", label: "In Service", input: "date", width: 136 },
      { key: "cost_basis", label: "Cost Basis", input: "decimal", defaultValue: "125000.00", width: 112 },
      { key: "depreciation_method", label: "Depr Method", input: "select", defaultValue: "macrs7", options: DEPR_METHOD_OPTIONS, width: 132 },
      { key: "asset_account", label: "Asset Acct", input: "text", defaultValue: "1510", width: 84 },
      { key: "accum_depr_account", label: "Accum Acct", input: "text", defaultValue: "1590", width: 84 },
      { key: "depr_expense_account", label: "Depr Acct", input: "text", defaultValue: "6520", width: 84 },
    ],
    buildCreatePayload: ({ id, code, name, company, values }) => ({
      id,
      company,
      asset_tag: code,
      name,
      category: strVal(values.category, "Machinery & Equipment"),
      in_service_date: strVal(values.in_service_date, todayIsoDate()),
      cost_basis: decVal(values.cost_basis, "10000.00"),
      salvage_value: "0.00",
      asset_account: strVal(values.asset_account, "1510"),
      accum_depr_account: strVal(values.accum_depr_account, "1590"),
      depr_expense_account: strVal(values.depr_expense_account, "6520"),
      depreciation_method: strVal(values.depreciation_method, "macrs7"),
    }),
    extractEditValues: (raw, fallbackName) => ({
      displayName: String(raw.name ?? fallbackName),
      values: {
        category: String(raw.category ?? "Machinery & Equipment"),
        in_service_date: String(raw.in_service_date ?? todayIsoDate()),
        cost_basis: String(raw.cost_basis ?? "10000.00"),
        depreciation_method: String(raw.depreciation_method ?? "macrs7"),
        asset_account: String(raw.asset_account ?? "1510"),
        accum_depr_account: String(raw.accum_depr_account ?? "1590"),
        depr_expense_account: String(raw.depr_expense_account ?? "6520"),
      },
    }),
    applyEditPayload: (existing, displayName, values) => ({
      ...existing,
      name: displayName,
      category: strVal(values.category, String(existing.category ?? "Machinery & Equipment")),
      in_service_date: strVal(values.in_service_date, String(existing.in_service_date ?? todayIsoDate())),
      cost_basis: decVal(values.cost_basis, String(existing.cost_basis ?? "10000.00")),
      depreciation_method: strVal(values.depreciation_method, String(existing.depreciation_method ?? "macrs7")),
      asset_account: strVal(values.asset_account, String(existing.asset_account ?? "1510")),
      accum_depr_account: strVal(values.accum_depr_account, String(existing.accum_depr_account ?? "1590")),
      depr_expense_account: strVal(values.depr_expense_account, String(existing.depr_expense_account ?? "6520")),
    }),
  },

  loans: {
    codeLabel: "Loan ID",
    codePlaceholder: "LN-EQ-2026",
    nameLabel: "Loan / Facility Name",
    namePlaceholder: "Equipment Term Note 2026",
    extraFields: [
      {
        key: "kind",
        label: "Kind",
        input: "select",
        defaultValue: "term_loan",
        options: [
          { value: "term_loan", label: "Term Loan" },
          { value: "operating_loc", label: "Operating LOC" },
        ],
        width: 130,
      },
      { key: "original_principal", label: "Principal", input: "decimal", defaultValue: "50000.00", width: 108 },
      { key: "annual_interest_rate_pct", label: "APR %", input: "decimal", defaultValue: "6.50", width: 82 },
      { key: "origination_date", label: "Originated", input: "date", width: 136 },
      { key: "liability_account", label: "Liab Acct", input: "text", defaultValue: "2500", width: 84 },
      { key: "interest_expense_account", label: "Int Acct", input: "text", defaultValue: "6600", width: 84 },
    ],
    buildCreatePayload: ({ id, name, company, values }) => {
      const principal = decVal(values.original_principal, "50000.00");
      return {
        id,
        company,
        name,
        kind: strVal(values.kind, "term_loan"),
        liability_account: strVal(values.liability_account, "2500"),
        interest_expense_account: strVal(values.interest_expense_account, "6600"),
        original_principal: principal,
        current_balance: principal,
        annual_interest_rate_pct: decVal(values.annual_interest_rate_pct, "6.50"),
        origination_date: strVal(values.origination_date, todayIsoDate()),
      };
    },
    extractEditValues: (raw, fallbackName) => ({
      displayName: String(raw.name ?? fallbackName),
      values: {
        kind: String(raw.kind ?? "term_loan"),
        original_principal: String(raw.original_principal ?? "50000.00"),
        annual_interest_rate_pct: String(raw.annual_interest_rate_pct ?? "6.50"),
        origination_date: String(raw.origination_date ?? todayIsoDate()),
        liability_account: String(raw.liability_account ?? "2500"),
        interest_expense_account: String(raw.interest_expense_account ?? "6600"),
      },
    }),
    applyEditPayload: (existing, displayName, values) => ({
      ...existing,
      name: displayName,
      kind: strVal(values.kind, String(existing.kind ?? "term_loan")),
      original_principal: decVal(values.original_principal, String(existing.original_principal ?? "50000.00")),
      annual_interest_rate_pct: decVal(
        values.annual_interest_rate_pct,
        String(existing.annual_interest_rate_pct ?? "6.50"),
      ),
      origination_date: strVal(values.origination_date, String(existing.origination_date ?? todayIsoDate())),
      liability_account: strVal(values.liability_account, String(existing.liability_account ?? "2500")),
      interest_expense_account: strVal(
        values.interest_expense_account,
        String(existing.interest_expense_account ?? "6600"),
      ),
    }),
  },

  "tax-profiles": {
    codeLabel: "Tax Profile ID",
    codePlaceholder: "TAX-US01",
    nameLabel: "Origin State (2-letter)",
    namePlaceholder: "NE",
    extraFields: [
      { key: "default_origin_zip", label: "Origin ZIP", input: "text", defaultValue: "68102", width: 100 },
      {
        key: "filing_frequency",
        label: "Filing Freq",
        input: "select",
        defaultValue: "quarterly",
        options: [
          { value: "monthly", label: "Monthly" },
          { value: "quarterly", label: "Quarterly" },
          { value: "semi_annual", label: "Semi-Annual" },
          { value: "annual", label: "Annual" },
        ],
        width: 122,
      },
      { key: "nexus_states", label: "Nexus States (CSV)", input: "text", placeholder: "NE, KS, MO", width: 150 },
    ],
    buildCreatePayload: ({ id, name, company, values }) => ({
      id,
      company,
      default_origin_state: name.trim().slice(0, 2).toUpperCase() || "NE",
      default_origin_zip: strVal(values.default_origin_zip, "68102"),
      filing_frequency: strVal(values.filing_frequency, "quarterly"),
      nexus_states: strVal(values.nexus_states, "")
        .split(",")
        .map((s) => s.trim().toUpperCase())
        .filter((s) => s.length > 0),
    }),
    extractEditValues: (raw, fallbackName) => ({
      displayName: String(raw.default_origin_state ?? fallbackName),
      values: {
        default_origin_zip: String(raw.default_origin_zip ?? "68102"),
        filing_frequency: String(raw.filing_frequency ?? "quarterly"),
        nexus_states: Array.isArray(raw.nexus_states) ? raw.nexus_states.map(String).join(", ") : "",
      },
    }),
    applyEditPayload: (existing, displayName, values) => ({
      ...existing,
      default_origin_state: displayName.trim().slice(0, 2).toUpperCase() || "NE",
      default_origin_zip: strVal(values.default_origin_zip, String(existing.default_origin_zip ?? "68102")),
      filing_frequency: strVal(values.filing_frequency, String(existing.filing_frequency ?? "quarterly")),
      nexus_states: strVal(values.nexus_states, "")
        .split(",")
        .map((s) => s.trim().toUpperCase())
        .filter((s) => s.length > 0),
    }),
  },

  "recurring-schedules": {
    codeLabel: "Schedule ID",
    codePlaceholder: "REC-FRI-01",
    nameLabel: "Schedule Name",
    namePlaceholder: "Friday Route Batch Invoicing",
    extraFields: [
      {
        key: "schedule_kind",
        label: "Kind",
        input: "select",
        defaultValue: "invoice",
        options: [
          { value: "invoice", label: "Invoice" },
          { value: "bill", label: "Bill" },
          { value: "journal", label: "Journal" },
          { value: "service_job", label: "Service Job" },
        ],
        width: 116,
      },
      {
        key: "cadence",
        label: "Cadence",
        input: "select",
        defaultValue: "weekly",
        options: [
          { value: "weekly", label: "Weekly" },
          { value: "biweekly", label: "Biweekly" },
          { value: "monthly", label: "Monthly" },
          { value: "quarterly", label: "Quarterly" },
          { value: "annual", label: "Annual" },
        ],
        width: 112,
      },
      { key: "day_of_week_or_month", label: "Day #", input: "number", defaultValue: "5", width: 74 },
      { key: "next_run_date", label: "Next Run", input: "date", width: 136 },
    ],
    buildCreatePayload: ({ id, name, company, values }) => ({
      id,
      company,
      schedule_kind: strVal(values.schedule_kind, "invoice"),
      name,
      cadence: strVal(values.cadence, "weekly"),
      day_of_week_or_month: Math.max(1, Math.min(31, intVal(values.day_of_week_or_month, 5))),
      next_run_date: strVal(values.next_run_date, todayIsoDate()),
      active: true,
    }),
    extractEditValues: (raw, fallbackName) => ({
      displayName: String(raw.name ?? fallbackName),
      values: {
        schedule_kind: String(raw.schedule_kind ?? "invoice"),
        cadence: String(raw.cadence ?? "weekly"),
        day_of_week_or_month: String(raw.day_of_week_or_month ?? 5),
        next_run_date: String(raw.next_run_date ?? todayIsoDate()),
      },
    }),
    applyEditPayload: (existing, displayName, values) => ({
      ...existing,
      name: displayName,
      schedule_kind: strVal(values.schedule_kind, String(existing.schedule_kind ?? "invoice")),
      cadence: strVal(values.cadence, String(existing.cadence ?? "weekly")),
      day_of_week_or_month: Math.max(1, Math.min(31, intVal(values.day_of_week_or_month, 5))),
      next_run_date: strVal(values.next_run_date, String(existing.next_run_date ?? todayIsoDate())),
    }),
  },

  "bank-connections": {
    codeLabel: "Connection ID",
    codePlaceholder: "BANK-1100",
    nameLabel: "Institution Name",
    namePlaceholder: "First National Business Bank",
    extraFields: [
      { key: "account_code", label: "GL Acct", input: "text", defaultValue: "1100", width: 88 },
      { key: "account_mask", label: "Last 4", input: "text", defaultValue: "4821", width: 82 },
      {
        key: "account_kind",
        label: "Acct Kind",
        input: "select",
        defaultValue: "checking",
        options: [
          { value: "checking", label: "Checking" },
          { value: "savings", label: "Savings" },
          { value: "credit_card", label: "Credit Card" },
          { value: "operating_loc", label: "Operating LOC" },
          { value: "loan", label: "Loan" },
        ],
        width: 126,
      },
      {
        key: "provider",
        label: "Feed Provider",
        input: "select",
        defaultValue: "manual_csv_ofx",
        options: [
          { value: "manual_csv_ofx", label: "Manual CSV / OFX" },
          { value: "plaid", label: "Plaid" },
          { value: "teller", label: "Teller" },
        ],
        width: 138,
      },
    ],
    buildCreatePayload: ({ id, name, company, values }) => ({
      id,
      company,
      account_code: strVal(values.account_code, "1100"),
      institution_name: name,
      account_mask: strVal(values.account_mask, "0000"),
      account_kind: strVal(values.account_kind, "checking"),
      provider: strVal(values.provider, "manual_csv_ofx"),
    }),
    extractEditValues: (raw, fallbackName) => ({
      displayName: String(raw.institution_name ?? fallbackName),
      values: {
        account_code: String(raw.account_code ?? "1100"),
        account_mask: String(raw.account_mask ?? "0000"),
        account_kind: String(raw.account_kind ?? "checking"),
        provider: String(raw.provider ?? "manual_csv_ofx"),
      },
    }),
    applyEditPayload: (existing, displayName, values) => ({
      ...existing,
      institution_name: displayName,
      account_code: strVal(values.account_code, String(existing.account_code ?? "1100")),
      account_mask: strVal(values.account_mask, String(existing.account_mask ?? "0000")),
      account_kind: strVal(values.account_kind, String(existing.account_kind ?? "checking")),
      provider: strVal(values.provider, String(existing.provider ?? "manual_csv_ofx")),
    }),
  },
};

function defaultFieldValuesForKind(kind: MasterEntitySlug, defaultPlant: string): Record<string, string | boolean> {
  const schema = ENTITY_FORM_SCHEMA[kind];
  const out: Record<string, string | boolean> = {};
  for (const field of schema.extraFields) {
    if (field.key === "plant_id") {
      out[field.key] = defaultPlant;
    } else if (field.input === "date") {
      out[field.key] = typeof field.defaultValue === "string" ? field.defaultValue : todayIsoDate();
    } else if (field.defaultValue !== undefined) {
      out[field.key] = field.defaultValue;
    } else {
      out[field.key] = field.input === "checkbox" ? false : "";
    }
  }
  return out;
}

function normalizeLiveMasterItems(
  items: Array<{ id: string; version: number; archived: boolean; data: Record<string, unknown> }>,
): MasterRow[] {
  return items.map((item) => {
    const d = item.data ?? {};
    const code = String(
      d.code ??
        d.sku ??
        d.company_code ??
        d.plant_id ??
        d.bin_code ??
        d.asset_tag ??
        d.account_code ??
        item.id,
    );
    const name = String(
      d.name ??
        d.legal_name ??
        d.title ??
        d.institution_name ??
        d.parent_item_id ??
        d.item_id ??
        d.part_id ??
        d.description ??
        item.id,
    );
    const metaParts: string[] = [];
    const co = d.company ?? d.company_code;
    if (co) metaParts.push(`Co ${String(co)}`);
    if (d.plant_id) metaParts.push(`Plant ${String(d.plant_id)}`);
    if (d.kind) metaParts.push(String(d.kind));
    if (d.base_unit) metaParts.push(String(d.base_unit));
    if (d.currency ?? d.base_currency) metaParts.push(String(d.currency ?? d.base_currency));
    return {
      id: item.id,
      code,
      name,
      status: item.archived ? "archived" : String(d.status ?? "active"),
      version: Number(item.version ?? 1),
      meta: metaParts.join(" · ") || "Active record",
      rawData: d,
    };
  });
}

export function MasterDataView() {
  const {
    activeTenant,
    tenants,
    isLiveServerConnected,
    liveAuthenticated,
    inspect,
    pushToast,
    reportApiError,
  } = useAppState();
  const queryClient = useQueryClient();

  const activeTenantObj = useMemo(
    () => tenants.find((t) => t.slug === activeTenant),
    [tenants, activeTenant],
  );
  const activeCompany = activeTenantObj?.companies?.[0] ?? "US01";

  const plantsQuery = useQuery({
    queryKey: ["master", activeTenant, "plants"],
    queryFn: () => bomcadApi.listMaster<PlantRecord>(activeTenant, "plants", { include_archived: false }),
    enabled: liveAuthenticated,
    retry: false,
  });

  const catalogItemsQuery = useQuery({
    queryKey: ["master", activeTenant, "items"],
    queryFn: () => bomcadApi.listMaster<ItemRecord>(activeTenant, "items", { include_archived: false }),
    enabled: liveAuthenticated,
    retry: false,
  });

  const tenantPlants = (activeTenantObj as (typeof activeTenantObj & { plants?: string[] }) | undefined)?.plants;
  const liveFirstPlant = plantsQuery.data?.items?.find((p) => !p.archived)?.id;
  const defaultPlant = tenantPlants?.[0] ?? liveFirstPlant ?? "P100";

  const catalogItems = useMemo<ItemRecord[]>(
    () => (catalogItemsQuery.data?.items ?? []).filter((i) => !i.archived).map((i) => i.data),
    [catalogItemsQuery.data],
  );

  const [kind, setKind] = useState<MasterEntitySlug>("customers");
  const isOrderKind = kind === "sales-orders" || kind === "purchase-orders";
  const [previewRowsByKind, setPreviewRowsByKind] =
    useState<Record<MasterEntitySlug, MasterRow[]>>(DEMO_MASTER_ROWS);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [newCode, setNewCode] = useState("");
  const [newName, setNewName] = useState("");
  const [extraValues, setExtraValues] = useState<Record<string, string | boolean>>(() =>
    defaultFieldValuesForKind("customers", defaultPlant),
  );
  const [createOrderLines, setCreateOrderLines] = useState<OrderLineDraft[]>(() => [createEmptyOrderLine(10)]);

  // Edit Drawer state (typed fields + multi-line order builder + optional raw JSON editor)
  const [editingRow, setEditingRow] = useState<MasterRow | null>(null);
  const [editName, setEditName] = useState("");
  const [editValues, setEditValues] = useState<Record<string, string | boolean>>({});
  const [editOrderLines, setEditOrderLines] = useState<OrderLineDraft[]>([]);
  const [editJsonMode, setEditJsonMode] = useState(false);
  const [editJsonText, setEditJsonText] = useState("");

  useEffect(() => {
    setExtraValues(defaultFieldValuesForKind(kind, defaultPlant));
    setCreateOrderLines([createEmptyOrderLine(10)]);
  }, [kind, defaultPlant]);

  const masterQuery = useQuery({
    queryKey: ["master", activeTenant, kind],
    queryFn: () => bomcadApi.listMaster(activeTenant, kind, { include_archived: true }),
    enabled: liveAuthenticated,
    retry: false,
  });

  useQueryErrorToast(`Master data (${kind})`, masterQuery.error, liveAuthenticated);

  const currentKindMeta = MASTER_ENTITY_KINDS.find((k) => k.slug === kind) ?? MASTER_ENTITY_KINDS[0];
  const currentSchema = ENTITY_FORM_SCHEMA[kind];

  const rows = useMemo<MasterRow[]>(() => {
    if (isLiveServerConnected) {
      if (masterQuery.data?.items) {
        return normalizeLiveMasterItems(masterQuery.data.items);
      }
      return [];
    }
    return previewRowsByKind[kind] ?? [];
  }, [isLiveServerConnected, masterQuery.data, previewRowsByKind, kind]);

  const openEditDrawer = (row: MasterRow) => {
    setEditingRow(row);
    setEditJsonMode(false);
    const raw = row.rawData ?? { id: row.id, company: activeCompany, code: row.code, name: row.name };
    const extracted = currentSchema.extractEditValues(raw, row.name);
    setEditName(extracted.displayName);
    setEditValues(extracted.values);
    if (kind === "sales-orders" || kind === "purchase-orders") {
      const existingLines = extractOrderLinesFromRaw(raw, kind);
      setEditOrderLines(existingLines.length > 0 ? existingLines : [createEmptyOrderLine(10)]);
    } else {
      setEditOrderLines([]);
    }
    setEditJsonText(JSON.stringify(raw, null, 2));
  };

  const handleCreate = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!newName.trim()) return;
    const code = (
      newCode.trim() || `${kind.slice(0, 3).toUpperCase()}-${rows.length + 1}`
    ).toUpperCase();
    const basePayload = currentSchema.buildCreatePayload({
      id: code,
      code,
      name: newName.trim(),
      company: activeCompany,
      defaultPlant,
      values: extraValues,
    });
    const payload =
      kind === "sales-orders" || kind === "purchase-orders"
        ? {
            ...basePayload,
            lines: buildOrderLinesPayload(createOrderLines, kind),
          }
        : basePayload;

    if (isLiveServerConnected) {
      try {
        await bomcadApi.createMaster(activeTenant, kind, payload);
        await queryClient.invalidateQueries({ queryKey: ["master", activeTenant, kind] });
        setNewCode("");
        setNewName("");
        setExtraValues(defaultFieldValuesForKind(kind, defaultPlant));
        setCreateOrderLines([createEmptyOrderLine(10)]);
        pushToast({ tone: "ok", title: `Created ${currentKindMeta.label} record ${code}` });
      } catch (err) {
        reportApiError(`Create ${currentKindMeta.label}`, err);
      }
      return;
    }

    const created: MasterRow = {
      id: code,
      code,
      name: newName.trim(),
      status: "active",
      version: 1,
      meta: `Company ${activeCompany} · v1`,
      rawData: payload,
    };
    setPreviewRowsByKind((prev) => ({ ...prev, [kind]: [created, ...(prev[kind] ?? [])] }));
    setNewCode("");
    setNewName("");
    setCreateOrderLines([createEmptyOrderLine(10)]);
    pushToast({ tone: "ok", title: `Created ${currentKindMeta.label} record ${code}` });
  };

  const handleSaveEdit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!editingRow) return;

    let payloadToSave: Record<string, unknown>;
    let nextDisplayName = editName.trim() || editingRow.name;

    if (editJsonMode) {
      try {
        const parsed = JSON.parse(editJsonText) as unknown;
        if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
          pushToast({ tone: "error", title: "JSON payload must be an object" });
          return;
        }
        payloadToSave = parsed as Record<string, unknown>;
        nextDisplayName = String(
          payloadToSave.name ??
            payloadToSave.legal_name ??
            payloadToSave.title ??
            payloadToSave.institution_name ??
            nextDisplayName,
        );
      } catch (parseErr) {
        pushToast({
          tone: "error",
          title: "Invalid JSON payload",
          detail: parseErr instanceof Error ? parseErr.message : String(parseErr),
        });
        return;
      }
    } else {
      if (!editName.trim()) return;
      const base =
        editingRow.rawData ??
        currentSchema.buildCreatePayload({
          id: editingRow.id,
          code: editingRow.code,
          name: editingRow.name,
          company: activeCompany,
          defaultPlant,
          values: editValues,
        });
      const editedPayload = currentSchema.applyEditPayload(base, editName.trim(), editValues, defaultPlant);
      if (kind === "sales-orders" || kind === "purchase-orders") {
        const builtLines = buildOrderLinesPayload(editOrderLines, kind);
        payloadToSave = {
          ...editedPayload,
          lines: builtLines.length > 0 ? builtLines : Array.isArray(base.lines) ? base.lines : [],
        };
      } else {
        payloadToSave = editedPayload;
      }
    }

    if (isLiveServerConnected) {
      try {
        await bomcadApi.updateMaster(
          activeTenant,
          kind,
          editingRow.id,
          editingRow.version,
          payloadToSave,
        );
        await queryClient.invalidateQueries({ queryKey: ["master", activeTenant, kind] });
        pushToast({
          tone: "ok",
          title: `Updated ${editingRow.id} (v${editingRow.version} → v${editingRow.version + 1})`,
        });
        setEditingRow(null);
      } catch (err) {
        reportApiError(`Update ${editingRow.id}`, err);
      }
      return;
    }

    setPreviewRowsByKind((prev) => ({
      ...prev,
      [kind]: (prev[kind] ?? []).map((r) =>
        r.id === editingRow.id
          ? { ...r, name: nextDisplayName, version: r.version + 1, rawData: payloadToSave }
          : r,
      ),
    }));
    pushToast({
      tone: "ok",
      title: `Updated ${editingRow.id} (v${editingRow.version} → v${editingRow.version + 1})`,
    });
    setEditingRow(null);
  };

  const handleArchive = async (row: MasterRow) => {
    if (isLiveServerConnected) {
      try {
        await bomcadApi.archiveMaster(activeTenant, kind, row.id, row.version);
        await queryClient.invalidateQueries({ queryKey: ["master", activeTenant, kind] });
        pushToast({
          tone: "info",
          title: `Archived ${row.id} (v${row.version} → v${row.version + 1})`,
        });
      } catch (err) {
        reportApiError(`Archive ${row.id}`, err);
      }
      return;
    }

    setPreviewRowsByKind((prev) => ({
      ...prev,
      [kind]: (prev[kind] ?? []).map((r) =>
        r.id === row.id ? { ...r, status: "archived", version: r.version + 1 } : r,
      ),
    }));
    pushToast({
      tone: "info",
      title: `Archived ${row.id} (v${row.version} → v${row.version + 1})`,
    });
  };

  const handleRestore = async (row: MasterRow) => {
    if (isLiveServerConnected) {
      try {
        await apiRequest<{ restored: boolean; version: number }>(
          `/tenants/${encodeURIComponent(activeTenant)}/master/${kind}/${encodeURIComponent(row.id)}/restore`,
          {
            method: "POST",
            headers: { "If-Match": String(row.version) },
            body: { expected_version: row.version },
          },
        );
        await queryClient.invalidateQueries({ queryKey: ["master", activeTenant, kind] });
        pushToast({
          tone: "ok",
          title: `Restored ${row.id} (v${row.version} → v${row.version + 1})`,
        });
      } catch (err) {
        reportApiError(`Restore ${row.id}`, err);
      }
      return;
    }

    setPreviewRowsByKind((prev) => ({
      ...prev,
      [kind]: (prev[kind] ?? []).map((r) =>
        r.id === row.id ? { ...r, status: "active", version: r.version + 1 } : r,
      ),
    }));
    pushToast({
      tone: "ok",
      title: `Restored ${row.id} (v${row.version} → v${row.version + 1})`,
    });
  };

  const columns = useMemo<ColumnDef<MasterRow, unknown>[]>(
    () => [
      {
        accessorKey: "id",
        header: "ID",
        cell: ({ row }) => (
          <span className="mono" style={{ fontWeight: 700 }}>
            {row.original.id}
          </span>
        ),
      },
      {
        accessorKey: "code",
        header: "Code",
        cell: ({ row }) => <span className="mono">{row.original.code}</span>,
      },
      { accessorKey: "name", header: "Display Name" },
      {
        accessorKey: "meta",
        header: "Attributes",
        cell: ({ row }) => (
          <span style={{ color: "var(--text-secondary)" }}>{row.original.meta}</span>
        ),
      },
      {
        accessorKey: "version",
        header: "Version",
        meta: { align: "right" },
        cell: ({ row }) => <span className="mono">v{row.original.version}</span>,
      },
      {
        accessorKey: "status",
        header: "Status",
        cell: ({ row }) => (
          <span
            className={`badge ${row.original.status === "archived" ? "badge-neutral" : "badge-green"}`}
          >
            {row.original.status}
          </span>
        ),
      },
      {
        id: "actions",
        header: "",
        meta: { align: "right" },
        cell: ({ row }) =>
          row.original.status !== "archived" ? (
            <div style={{ display: "inline-flex", gap: 4 }} onClick={(e) => e.stopPropagation()}>
              <button
                type="button"
                className="btn btn-ghost"
                onClick={() => openEditDrawer(row.original)}
                title="Edit record"
                aria-label={`Edit ${row.original.id}`}
              >
                <Pencil size={12} />
              </button>
              <button
                type="button"
                className="btn btn-ghost"
                onClick={() => void handleArchive(row.original)}
                title="Soft-archive record"
                aria-label={`Archive ${row.original.id}`}
              >
                <Archive size={12} />
              </button>
            </div>
          ) : (
            <div style={{ display: "inline-flex", gap: 4 }} onClick={(e) => e.stopPropagation()}>
              <button
                type="button"
                className="btn btn-ghost"
                onClick={() => void handleRestore(row.original)}
                title="Restore archived record"
                aria-label={`Restore ${row.original.id}`}
              >
                <RotateCcw size={12} />
                <span>Restore</span>
              </button>
            </div>
          ),
      },
    ],
    [kind, isLiveServerConnected, activeTenant, activeCompany],
  );

  const renderSchemaField = (
    field: SchemaFieldDef,
    values: Record<string, string | boolean>,
    setValues: React.Dispatch<React.SetStateAction<Record<string, string | boolean>>>,
    idPrefix: string,
  ) => {
    const inputId = `${idPrefix}-${field.key}`;
    if (field.input === "checkbox") {
      return (
        <label
          key={field.key}
          htmlFor={inputId}
          style={{
            display: "inline-flex",
            alignItems: "center",
            gap: 6,
            height: 32,
            fontSize: "var(--text-xs)",
            color: "var(--text-secondary)",
            cursor: "pointer",
          }}
        >
          <input
            id={inputId}
            type="checkbox"
            checked={Boolean(values[field.key])}
            onChange={(e) => setValues((prev) => ({ ...prev, [field.key]: e.target.checked }))}
          />
          <span>{field.label}</span>
        </label>
      );
    }

    if (field.input === "select") {
      return (
        <div key={field.key} className="field" style={{ width: field.width ?? 140 }}>
          <label htmlFor={inputId}>{field.label}</label>
          <select
            id={inputId}
            className="select"
            value={String(values[field.key] ?? "")}
            onChange={(e) => setValues((prev) => ({ ...prev, [field.key]: e.target.value }))}
          >
            {(field.options ?? []).map((opt) => (
              <option key={opt.value} value={opt.value}>
                {opt.label}
              </option>
            ))}
          </select>
        </div>
      );
    }

    return (
      <div key={field.key} className="field" style={{ width: field.width ?? 130 }}>
        <label htmlFor={inputId}>{field.label}</label>
        <input
          id={inputId}
          type={field.input === "date" ? "date" : field.input === "number" ? "number" : "text"}
          className={`input ${field.input === "decimal" || field.input === "number" ? "mono num" : ""}`}
          placeholder={field.placeholder}
          value={String(values[field.key] ?? "")}
          onChange={(e) => setValues((prev) => ({ ...prev, [field.key]: e.target.value }))}
        />
      </div>
    );
  };

  const renderOrderLinesEditor = (
    orderKind: "sales-orders" | "purchase-orders",
    lines: OrderLineDraft[],
    setLines: React.Dispatch<React.SetStateAction<OrderLineDraft[]>>,
    prefix: "create" | "edit",
  ) => (
    <div
      data-testid={`md-${prefix}-order-lines`}
      style={{
        display: "flex",
        flexDirection: "column",
        gap: 8,
        width: "100%",
        paddingTop: 10,
        borderTop: "1px solid var(--border-hairline)",
      }}
    >
      <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 8 }}>
        <span style={{ fontSize: "var(--text-xs)", fontWeight: 650, color: "var(--text-secondary)" }}>
          {orderKind === "sales-orders" ? "Sales Order Line Items" : "Purchase Order Line Items"} ({lines.length})
        </span>
        <button
          type="button"
          className="btn"
          data-testid={`md-${prefix}-add-line-btn`}
          onClick={() =>
            setLines((prev) => [
              ...prev,
              createEmptyOrderLine((prev[prev.length - 1]?.line_no ?? 0) + 10),
            ])
          }
        >
          <Plus size={12} />
          <span>+ Add Line</span>
        </button>
      </div>
      <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
        {lines.map((line, idx) => (
          <div
            key={`${prefix}-line-${idx}`}
            style={{
              display: "grid",
              gridTemplateColumns:
                orderKind === "purchase-orders"
                  ? "1.1fr 1.3fr 1.4fr 0.65fr 0.75fr 0.85fr auto"
                  : "1.3fr 1.5fr 0.7fr 0.8fr 0.9fr auto",
              gap: 6,
              alignItems: "end",
            }}
          >
            {orderKind === "purchase-orders" && (
              <div className="field">
                <label>Category</label>
                <select
                  className="select"
                  value={line.item_category}
                  onChange={(e) =>
                    setLines((prev) =>
                      prev.map((l, i) =>
                        i === idx
                          ? { ...l, item_category: e.target.value as OrderLineDraft["item_category"] }
                          : l,
                      ),
                    )
                  }
                >
                  <option value="stock">Stock</option>
                  <option value="non_stock">Non-Stock</option>
                  <option value="service">Service</option>
                </select>
              </div>
            )}
            <div className="field">
              <label>Part ID</label>
              <input
                className="input mono"
                list="md-catalog-item-options"
                placeholder="PRT-001"
                value={line.item_id}
                onChange={(e) => {
                  const val = e.target.value;
                  const matched = catalogItems.find((it) => it.id === val || it.sku === val);
                  setLines((prev) =>
                    prev.map((l, i) =>
                      i === idx
                        ? {
                            ...l,
                            item_id: val,
                            ...(matched
                              ? {
                                  description: matched.name,
                                  unit: matched.base_unit || l.unit,
                                  unit_amount:
                                    orderKind === "sales-orders"
                                      ? matched.default_sell_price || l.unit_amount
                                      : matched.standard_unit_cost_6dp || l.unit_amount,
                                }
                              : {}),
                          }
                        : l,
                    ),
                  );
                }}
              />
            </div>
            <div className="field">
              <label>Description</label>
              <input
                className="input"
                placeholder="Line description"
                value={line.description}
                onChange={(e) =>
                  setLines((prev) =>
                    prev.map((l, i) => (i === idx ? { ...l, description: e.target.value } : l)),
                  )
                }
              />
            </div>
            <div className="field">
              <label>Qty</label>
              <input
                className="input mono num"
                value={line.qty_ordered}
                onChange={(e) =>
                  setLines((prev) =>
                    prev.map((l, i) => (i === idx ? { ...l, qty_ordered: e.target.value } : l)),
                  )
                }
              />
            </div>
            <div className="field">
              <label>Unit</label>
              <select
                className="select mono"
                value={line.unit}
                onChange={(e) =>
                  setLines((prev) =>
                    prev.map((l, i) => (i === idx ? { ...l, unit: e.target.value } : l)),
                  )
                }
              >
                {UNIT_OPTIONS.map((u) => (
                  <option key={u.value} value={u.value}>
                    {u.value}
                  </option>
                ))}
              </select>
            </div>
            <div className="field">
              <label>{orderKind === "sales-orders" ? "Unit Price" : "Unit Cost"}</label>
              <input
                className="input mono num"
                value={line.unit_amount}
                onChange={(e) =>
                  setLines((prev) =>
                    prev.map((l, i) => (i === idx ? { ...l, unit_amount: e.target.value } : l)),
                  )
                }
              />
            </div>
            <button
              type="button"
              className="btn btn-icon btn-ghost"
              disabled={lines.length <= 1}
              title="Remove line"
              aria-label={`Remove line ${idx + 1}`}
              onClick={() => setLines((prev) => prev.filter((_, i) => i !== idx))}
            >
              <Trash2 size={13} />
            </button>
          </div>
        ))}
      </div>
    </div>
  );

  return (
    <>
      <datalist id="md-catalog-item-options">
        {catalogItems.map((it) => (
          <option key={it.id} value={it.id}>
            {it.name}
          </option>
        ))}
      </datalist>
      <div className="view-header">
        <div>
          <h1 className="view-title">Master Data &amp; Contacts</h1>
          <p className="view-subtitle">
            Manage customers, vendors, parts, accounts, and plant records for Company {activeCompany} with versioned edit protection.
          </p>
        </div>
      </div>

      {/* 21-Entity Pill Grid */}
      <div style={{ display: "flex", flexWrap: "wrap", gap: 5 }}>
        {MASTER_ENTITY_KINDS.map((item) => {
          const count =
            isLiveServerConnected && kind === item.slug
              ? rows.length
              : isLiveServerConnected
                ? null
                : (previewRowsByKind[item.slug] ?? []).length;
          return (
            <button
              key={item.slug}
              type="button"
              className={`btn ${kind === item.slug ? "btn-primary" : ""}`}
              onClick={() => {
                setKind(item.slug);
                setSelectedId(null);
                setEditingRow(null);
              }}
              style={{ fontSize: "var(--text-xs)" }}
            >
              <span>{item.label}</span>
              {count !== null && (
                <span className="mono" style={{ opacity: 0.78 }}>
                  ({count})
                </span>
              )}
            </button>
          );
        })}
      </div>

      {/* Schema-Driven Create Bar (pinned to crates/master/src/types.rs) */}
      <form className="card" onSubmit={handleCreate}>
        <div
          className="card-body"
          style={{ display: "flex", alignItems: "flex-end", gap: 10, flexWrap: "wrap" }}
        >
          <div className="field" style={{ width: 155 }}>
            <label htmlFor="md-code">{currentSchema.codeLabel}</label>
            <input
              id="md-code"
              className="input mono"
              placeholder={currentSchema.codePlaceholder}
              value={newCode}
              onChange={(e) => setNewCode(e.target.value)}
            />
          </div>
          <div className="field" style={{ flex: 1, minWidth: 200 }}>
            <label htmlFor="md-name">{currentSchema.nameLabel}</label>
            <input
              id="md-name"
              className="input"
              required
              placeholder={currentSchema.namePlaceholder}
              value={newName}
              onChange={(e) => setNewName(e.target.value)}
            />
          </div>
          {currentSchema.extraFields.map((field) =>
            renderSchemaField(field, extraValues, setExtraValues, "md-create"),
          )}
          <button type="submit" className="btn btn-primary">
            <Plus size={14} />
            <span>Add Record</span>
          </button>
          {isOrderKind &&
            renderOrderLinesEditor(
              kind as "sales-orders" | "purchase-orders",
              createOrderLines,
              setCreateOrderLines,
              "create",
            )}
        </div>
      </form>

      {/* CAS PUT Edit Drawer */}
      <DrawerModal
        open={Boolean(editingRow)}
        onClose={() => setEditingRow(null)}
        title={editingRow ? `Edit ${currentKindMeta.label} · ${editingRow.id}` : "Edit Record"}
        subtitle={
          editingRow
            ? `Version ${editingRow.version} · Company ${activeCompany}`
            : undefined
        }
        width="md"
        footer={
          <>
            <button type="button" className="btn" onClick={() => setEditingRow(null)}>
              Cancel
            </button>
            <button type="submit" form="md-edit-form" className="btn btn-primary">
              Save Changes
            </button>
          </>
        }
      >
        {editingRow && (
          <form id="md-edit-form" onSubmit={handleSaveEdit} style={{ display: "flex", flexDirection: "column", gap: 12 }}>
            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
              <span className="badge badge-neutral mono">v{editingRow.version}</span>
              <div className="segmented" role="group" aria-label="Edit mode">
                <button
                  type="button"
                  className={!editJsonMode ? "active" : ""}
                  onClick={() => setEditJsonMode(false)}
                >
                  Fields
                </button>
                <button
                  type="button"
                  className={editJsonMode ? "active" : ""}
                  onClick={() => {
                    const base = editingRow.rawData ?? {};
                    const mergedBase = currentSchema.applyEditPayload(
                      base,
                      editName.trim() || editingRow.name,
                      editValues,
                      defaultPlant,
                    );
                    const merged =
                      kind === "sales-orders" || kind === "purchase-orders"
                        ? {
                            ...mergedBase,
                            lines:
                              buildOrderLinesPayload(editOrderLines, kind).length > 0
                                ? buildOrderLinesPayload(editOrderLines, kind)
                                : Array.isArray(base.lines)
                                  ? base.lines
                                  : [],
                          }
                        : mergedBase;
                    setEditJsonText(JSON.stringify(merged, null, 2));
                    setEditJsonMode(true);
                  }}
                >
                  Advanced JSON
                </button>
              </div>
            </div>

            {!editJsonMode ? (
              <div className="form-grid" style={{ display: "flex", flexWrap: "wrap", gap: 10 }}>
                <div className="field" style={{ flex: "1 1 100%" }}>
                  <label htmlFor="md-edit-name">{currentSchema.nameLabel}</label>
                  <input
                    id="md-edit-name"
                    className="input"
                    required
                    value={editName}
                    onChange={(e) => setEditName(e.target.value)}
                  />
                </div>
                {currentSchema.extraFields.map((field) =>
                  renderSchemaField(field, editValues, setEditValues, "md-edit"),
                )}
                {isOrderKind &&
                  renderOrderLinesEditor(
                    kind as "sales-orders" | "purchase-orders",
                    editOrderLines,
                    setEditOrderLines,
                    "edit",
                  )}
              </div>
            ) : (
              <div className="field">
                <label htmlFor="md-edit-json">Full Master Record JSON</label>
                <textarea
                  id="md-edit-json"
                  className="textarea mono"
                  rows={16}
                  value={editJsonText}
                  onChange={(e) => setEditJsonText(e.target.value)}
                  style={{ fontSize: "var(--text-xs)", lineHeight: 1.5 }}
                />
              </div>
            )}
          </form>
        )}
      </DrawerModal>

      <div className="card">
        <div className="card-header">
          <h2 className="card-title">
            <Database size={14} />
            <span>{currentKindMeta.label}</span>
          </h2>
          <span className="badge badge-neutral mono">{rows.length} rows</span>
        </div>
        <DataTable
          data={rows}
          columns={columns}
          getRowId={(r) => r.id}
          selectedId={selectedId}
          onSelectRow={(row) => {
            setSelectedId(row.id);
            const rawItems = row.rawData
              ? Object.entries(row.rawData)
                  .filter(([, val]) => val !== null && val !== undefined && typeof val !== "object")
                  .slice(0, 8)
                  .map(([k, val]) => ({ label: k, value: String(val), mono: true }))
              : [];
            inspect({
              id: row.id,
              kind: `Master · ${currentKindMeta.label}`,
              area: "operations",
              title: row.name,
              status: { label: row.status, tone: row.status === "archived" ? "neutral" : "green" },
              version: row.version,
              deepLink: `bomcad://${activeTenant}/operations/master/${kind}/${row.id}`,
              sections: [
                {
                  title: "Master Record",
                  items: [
                    { label: "Entity Kind", value: kind, mono: true },
                    { label: "Code", value: row.code, mono: true },
                    { label: "Version", value: `v${row.version}`, mono: true },
                    { label: "Details", value: row.meta },
                  ],
                },
                ...(rawItems.length > 0
                  ? [
                      {
                        title: "Persisted Attributes",
                        items: rawItems,
                      },
                    ]
                  : []),
              ],
            });
          }}
          searchPlaceholder={`Filter ${currentKindMeta.label.toLowerCase()}…`}
        />
      </div>
    </>
  );
}
