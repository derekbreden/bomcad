import React, { useEffect, useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import type { ColumnDef } from "@tanstack/react-table";
import { BookOpen, Copy, Database, Plus, Trash2, UserPlus } from "lucide-react";
import { DataTable } from "../../components/DataTable";
import { DrawerModal } from "../../components/DrawerModal";
import { RowActionMenu } from "../../components/RowActionMenu";
import { apiRequest, bomcadApi } from "../../api/client";
import { useQueryErrorToast } from "../../api/useQueryErrorToast";
import { DEMO_MASTER_ROWS } from "../../data/demoWorkspace";
import { isHanaSandboxTenant } from "../../data/hanaSandboxData";
import { todayIsoDate } from "../../lib/format";
import { formatAccountRole, formatEnumLabel, formatStatusLabel } from "../../lib/enumLabels";
import { consumeNavHint, emitNavHints, useNavHintListener } from "../../lib/navHints";
import { getProfileConfig } from "../../lib/profiles";
import { useAppState, useCapabilities } from "../../state/AppStateContext";
import {
  CUSTOMER_TIER_OPTIONS,
  MASTER_ENTITY_KINDS,
  type ItemRecord,
  type MasterEntitySlug,
  type PlantRecord,
  type SalesPriceListDto,
  type VendorRecord,
  type WorkCenterRecord,
} from "../../types/domain";
import { MrpItemMasterModal } from "./MrpItemMasterModal";

type MasterViewTab = MasterEntitySlug | "accounts";
type MasterWriteAction = "create" | "update" | "archive" | "restore";

const MASTER_DATA_SLUGS = new Set<MasterViewTab>([
  "items",
  "service-items",
  "boms",
  "routings",
  "work-centers",
  "customers",
  "vendors",
  "companies",
  "plants",
  "bins",
]);

const TRANSACTIONAL_DOC_SLUGS = new Set<MasterViewTab>([
  "sales-orders",
  "quotes",
  "work-orders",
  "purchase-orders",
  "requisitions",
  "planned-orders",
]);

const AG_FARM_TABS: Array<{ slug: MasterViewTab; label: string }> = [
  { slug: "items", label: "Items / Parts" },
  { slug: "customers", label: "Customers" },
  { slug: "vendors", label: "Vendors" },
];

const OPS_MASTER_DATA_TABS: Array<{ slug: MasterViewTab; label: string }> = [
  "items",
  "service-items",
  "boms",
  "routings",
  "work-centers",
  "customers",
  "vendors",
  "companies",
  "plants",
  "bins",
]
  .map((slug) => MASTER_ENTITY_KINDS.find((k) => k.slug === slug))
  .filter((k): k is (typeof MASTER_ENTITY_KINDS)[number] => Boolean(k))
  .map((k) => ({ slug: k.slug as MasterViewTab, label: k.label }));

const OPS_TRANSACTIONAL_TABS: Array<{ slug: MasterViewTab; label: string }> = [
  "sales-orders",
  "quotes",
  "work-orders",
  "purchase-orders",
  "requisitions",
  "planned-orders",
]
  .map((slug) => MASTER_ENTITY_KINDS.find((k) => k.slug === slug))
  .filter((k): k is (typeof MASTER_ENTITY_KINDS)[number] => Boolean(k))
  .map((k) => ({ slug: k.slug as MasterViewTab, label: k.label }));

const OPS_MASTER_TABS: Array<{ slug: MasterViewTab; label: string }> = [
  ...OPS_MASTER_DATA_TABS,
  ...OPS_TRANSACTIONAL_TABS,
];

const ACCOUNT_TYPE_OPTIONS: Array<{ value: string; label: string }> = [
  { value: "asset", label: "Asset" },
  { value: "liability", label: "Liability" },
  { value: "equity", label: "Equity" },
  { value: "revenue", label: "Revenue" },
  { value: "expense", label: "Expense" },
  { value: "contra_asset", label: "Contra Asset" },
  { value: "clearing", label: "Clearing" },
];

interface AccountMasterRow {
  code: string;
  name: string;
  account_type: string;
  role: string;
  tax_line_hint: string;
  parent_code: string;
  is_active: boolean;
  rawData?: Record<string, unknown>;
}

const DEMO_ACCOUNTS_SEED: AccountMasterRow[] = [
  { code: "1100", name: "Operating Checking", account_type: "asset", role: "bank", tax_line_hint: "", parent_code: "", is_active: true },
  { code: "1200", name: "Accounts Receivable", account_type: "asset", role: "ar", tax_line_hint: "", parent_code: "", is_active: true },
  { code: "1510", name: "Farm Machinery & Equipment", account_type: "asset", role: "fixed_asset", tax_line_hint: "Form 4562", parent_code: "", is_active: true },
  { code: "2000", name: "Accounts Payable", account_type: "liability", role: "ap", tax_line_hint: "", parent_code: "", is_active: true },
  { code: "4100", name: "Crop & Grain Sales", account_type: "revenue", role: "income", tax_line_hint: "Schedule F Line 2", parent_code: "", is_active: true },
  { code: "5110", name: "Seed, Fertilizer & Chemicals", account_type: "expense", role: "cogs", tax_line_hint: "Schedule F Line 17", parent_code: "", is_active: true },
  { code: "6120", name: "Off-Road Diesel & Farm Fuel", account_type: "expense", role: "fuel", tax_line_hint: "Schedule F Line 19 / Form 4136", parent_code: "", is_active: true },
];

interface BomLineDraft {
  line_no: number;
  component_item_id: string;
  qty_per: string;
  unit: string;
  component_scrap_pct: string;
  effective_from: string;
  effective_to: string;
  is_phantom: boolean;
  preserved?: Record<string, unknown>;
}

function createEmptyBomLine(lineNo: number): BomLineDraft {
  return {
    line_no: lineNo,
    component_item_id: "",
    qty_per: "1",
    unit: "ea",
    component_scrap_pct: "0",
    effective_from: "",
    effective_to: "",
    is_phantom: false,
  };
}

function extractBomLinesFromRaw(raw: Record<string, unknown>): BomLineDraft[] {
  if (!Array.isArray(raw.lines)) return [];
  return (raw.lines as Array<Record<string, unknown>>).map((l, idx) => ({
    line_no: Number(l.line_no ?? (idx + 1) * 10),
    component_item_id: String(l.component_item_id ?? l.component_part_id ?? ""),
    qty_per: String(l.qty_per ?? "1"),
    unit: String(l.unit ?? "ea").toLowerCase(),
    component_scrap_pct: String(l.component_scrap_pct ?? l.scrap_pct ?? "0"),
    effective_from: String(l.effective_from ?? l.valid_from ?? ""),
    effective_to: String(l.effective_to ?? l.valid_to ?? ""),
    is_phantom: Boolean(l.is_phantom),
    preserved: l,
  }));
}

function buildBomLinesPayload(drafts: BomLineDraft[]): Array<Record<string, unknown>> {
  return drafts
    .filter((d) => d.component_item_id.trim().length > 0)
    .map((d) => {
      const base = d.preserved ? { ...d.preserved } : {};
      delete base.valid_from;
      delete base.valid_to;
      delete base.effective_from;
      delete base.effective_to;
      const effFrom = d.effective_from.trim();
      const effTo = d.effective_to.trim();
      return {
        ...base,
        component_item_id: d.component_item_id.trim(),
        qty_per: decVal(d.qty_per, "1"),
        unit: strVal(d.unit, "ea").toLowerCase(),
        component_scrap_pct: decVal(d.component_scrap_pct, "0"),
        is_phantom: d.is_phantom,
        ...(effFrom ? { effective_from: effFrom } : {}),
        ...(effTo ? { effective_to: effTo } : {}),
      };
    });
}

interface RoutingOpDraft {
  op_seq: string;
  name: string;
  work_center_id: string;
  setup_minutes: string;
  run_minutes_per_unit: string;
  is_outside_process: boolean;
  subcontract_vendor_id: string;
  preserved?: Record<string, unknown>;
}

function createEmptyRoutingOp(seq: number): RoutingOpDraft {
  return {
    op_seq: String(seq),
    name: "",
    work_center_id: "",
    setup_minutes: "15",
    run_minutes_per_unit: "5",
    is_outside_process: false,
    subcontract_vendor_id: "",
  };
}

function extractRoutingOpsFromRaw(raw: Record<string, unknown>): RoutingOpDraft[] {
  if (!Array.isArray(raw.ops)) return [];
  return (raw.ops as Array<Record<string, unknown>>).map((op, idx) => ({
    op_seq: String(op.op_seq ?? (idx + 1) * 10),
    name: String(op.name ?? ""),
    work_center_id: String(op.work_center_id ?? ""),
    setup_minutes: String(op.setup_minutes ?? "0"),
    run_minutes_per_unit: String(op.run_minutes_per_unit ?? "0"),
    is_outside_process: Boolean(op.is_outside_process),
    subcontract_vendor_id: String(op.subcontract_vendor_id ?? ""),
    preserved: op,
  }));
}

function buildRoutingOpsPayload(drafts: RoutingOpDraft[]): Array<Record<string, unknown>> {
  return drafts
    .filter((d) => d.name.trim().length > 0 || d.work_center_id.trim().length > 0)
    .map((d, idx) => {
      const base = d.preserved ? { ...d.preserved } : {};
      delete base.subcontract_vendor_id;
      const vendor = d.subcontract_vendor_id.trim();
      const seq = Math.max(1, intVal(d.op_seq, (idx + 1) * 10));
      return {
        ...base,
        op_seq: seq,
        name: d.name.trim() || `Operation ${seq}`,
        work_center_id: d.work_center_id.trim() || "WC-01",
        setup_minutes: decVal(d.setup_minutes, "0"),
        run_minutes_per_unit: decVal(d.run_minutes_per_unit, "0"),
        is_outside_process: d.is_outside_process,
        ...(d.is_outside_process && vendor ? { subcontract_vendor_id: vendor } : {}),
      };
    });
}

interface PostalAddressDraft {
  street: string;
  street2: string;
  city: string;
  state: string;
  postal_code: string;
  country_iso2: string;
}

interface CustomerContactDraft {
  id: string;
  name: string;
  role: string;
  email: string;
  phone: string;
  is_primary: boolean;
}

interface CustomerExtraDraft {
  billing_address: PostalAddressDraft;
  shipping_address: PostalAddressDraft;
  contacts: CustomerContactDraft[];
}

function createEmptyAddress(): PostalAddressDraft {
  return {
    street: "",
    street2: "",
    city: "",
    state: "",
    postal_code: "",
    country_iso2: "US",
  };
}

function createEmptyContact(idx: number): CustomerContactDraft {
  return {
    id: `CNT-${idx + 1}`,
    name: "",
    role: "",
    email: "",
    phone: "",
    is_primary: idx === 0,
  };
}

function createEmptyCustomerExtra(): CustomerExtraDraft {
  return {
    billing_address: createEmptyAddress(),
    shipping_address: createEmptyAddress(),
    contacts: [],
  };
}

function extractAddressFromRaw(addr: unknown): PostalAddressDraft {
  if (!addr || typeof addr !== "object") return createEmptyAddress();
  const a = addr as Record<string, unknown>;
  return {
    street: String(a.street ?? ""),
    street2: String(a.street2 ?? ""),
    city: String(a.city ?? ""),
    state: String(a.state ?? ""),
    postal_code: String(a.postal_code ?? ""),
    country_iso2: String(a.country_iso2 ?? "US"),
  };
}

function buildAddressPayload(draft: PostalAddressDraft): Record<string, unknown> | undefined {
  const hasContent =
    draft.street.trim().length > 0 ||
    draft.street2.trim().length > 0 ||
    draft.city.trim().length > 0 ||
    draft.state.trim().length > 0 ||
    draft.postal_code.trim().length > 0;
  if (!hasContent) return undefined;
  return {
    street: draft.street.trim(),
    ...(draft.street2.trim() ? { street2: draft.street2.trim() } : {}),
    city: draft.city.trim(),
    state: draft.state.trim(),
    postal_code: draft.postal_code.trim(),
    country_iso2: (draft.country_iso2.trim() || "US").toUpperCase(),
  };
}

function extractCustomerExtraFromRaw(raw: Record<string, unknown>): CustomerExtraDraft {
  const rawContacts = Array.isArray(raw.contacts) ? (raw.contacts as Array<Record<string, unknown>>) : [];
  return {
    billing_address: extractAddressFromRaw(raw.billing_address),
    shipping_address: extractAddressFromRaw(raw.shipping_address),
    contacts: rawContacts.map((c, idx) => ({
      id: String(c.id ?? `CNT-${idx + 1}`),
      name: String(c.name ?? ""),
      role: String(c.role ?? ""),
      email: String(c.email ?? ""),
      phone: String(c.phone ?? ""),
      is_primary: Boolean(c.is_primary),
    })),
  };
}

function applyCustomerExtraToPayload(
  base: Record<string, unknown>,
  extra: CustomerExtraDraft,
): Record<string, unknown> {
  const next: Record<string, unknown> = { ...base };
  const billing = buildAddressPayload(extra.billing_address);
  const shipping = buildAddressPayload(extra.shipping_address);
  if (billing) next.billing_address = billing;
  else delete next.billing_address;
  if (shipping) next.shipping_address = shipping;
  else delete next.shipping_address;

  const contacts = extra.contacts
    .filter((c) => c.name.trim().length > 0)
    .map((c, idx) => ({
      id: c.id.trim() || `CNT-${idx + 1}`,
      name: c.name.trim(),
      ...(c.role.trim() ? { role: c.role.trim() } : {}),
      ...(c.email.trim() ? { email: c.email.trim() } : {}),
      ...(c.phone.trim() ? { phone: c.phone.trim() } : {}),
      is_primary: c.is_primary,
    }));
  if (contacts.length > 0) next.contacts = contacts;
  else delete next.contacts;

  return next;
}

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
  optional?: boolean;
  datalistId?: string;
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

function optDec(v: string | boolean | undefined): string | undefined {
  if (typeof v !== "string") return undefined;
  const cleaned = v.trim().replace(/[$,\s]/g, "");
  if (cleaned.length > 0 && !Number.isNaN(Number(cleaned))) {
    return cleaned;
  }
  return undefined;
}

function normalizeCustomerTierValue(rawTier: unknown): string {
  const s = String(rawTier ?? "").trim();
  if (!s) return "Standard";
  const lower = s.toLowerCase();
  if (lower === "standard") return "Standard";
  if (lower === "silver" || lower === "preferred") return "Silver";
  if (lower === "gold") return "Gold";
  if (lower === "platinum" || lower === "vip") return "Platinum";
  if (lower === "distributor" || lower === "wholesale") return "Distributor";
  if (lower === "oem") return "OEM";
  if (lower === "intercompany") return "Intercompany";
  const matched = CUSTOMER_TIER_OPTIONS.find((opt) => opt.value.toLowerCase() === lower);
  return matched ? matched.value : s;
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
      { key: "email", label: "Email", input: "text", placeholder: "ap@customer.com", width: 170 },
      { key: "phone", label: "Phone", input: "text", placeholder: "555-0100", width: 120 },
      { key: "payment_terms_days", label: "Net Days", input: "number", defaultValue: "30", width: 84 },
      { key: "credit_limit", label: "Credit Limit", input: "decimal", placeholder: "e.g. 50000.00", width: 118 },
      {
        key: "customer_tier",
        label: "Customer Tier",
        input: "select",
        defaultValue: "Standard",
        options: CUSTOMER_TIER_OPTIONS.map((opt) => ({ value: opt.value, label: opt.label })),
        width: 152,
      },
      { key: "price_list_id", label: "Price List", input: "text", placeholder: "Optional ID", width: 124, datalistId: "md-price-list-options" },
      { key: "delivery_block", label: "Delivery Block", input: "text", placeholder: "None", width: 118, datalistId: "md-delivery-block-options" },
      { key: "billing_block", label: "Billing Block", input: "text", placeholder: "None", width: 118, datalistId: "md-billing-block-options" },
      { key: "exemption_cert_no", label: "Tax Exempt Cert #", input: "text", placeholder: "Cert number", width: 132 },
      { key: "tax_exempt", label: "Tax Exempt", input: "checkbox", defaultValue: false },
      { key: "credit_hold", label: "Credit Hold", input: "checkbox", defaultValue: false },
    ],
    buildCreatePayload: ({ id, code, name, company, values }) => ({
      id,
      company,
      code,
      name,
      ...(optStr(values.email) ? { email: optStr(values.email) } : {}),
      ...(optStr(values.phone) ? { phone: optStr(values.phone) } : {}),
      payment_terms_days: intVal(values.payment_terms_days, 30),
      ...(optDec(values.credit_limit) ? { credit_limit: optDec(values.credit_limit) } : {}),
      tax_exempt: boolVal(values.tax_exempt, false),
      ...(optStr(values.exemption_cert_no) ? { exemption_cert_no: optStr(values.exemption_cert_no) } : {}),
      credit_hold: boolVal(values.credit_hold, false),
      ...(optStr(values.delivery_block) ? { delivery_block: optStr(values.delivery_block) } : {}),
      ...(optStr(values.billing_block) ? { billing_block: optStr(values.billing_block) } : {}),
      ...(optStr(values.customer_tier) ? { customer_tier: optStr(values.customer_tier) } : {}),
      ...(optStr(values.price_list_id) ? { price_list_id: optStr(values.price_list_id) } : {}),
    }),
    extractEditValues: (raw, fallbackName) => ({
      displayName: String(raw.name ?? fallbackName),
      values: {
        email: String(raw.email ?? ""),
        phone: String(raw.phone ?? ""),
        payment_terms_days: String(raw.payment_terms_days ?? 30),
        credit_limit: raw.credit_limit !== undefined && raw.credit_limit !== null ? String(raw.credit_limit) : "",
        customer_tier: normalizeCustomerTierValue(raw.customer_tier),
        price_list_id: String(raw.price_list_id ?? ""),
        delivery_block: String(raw.delivery_block ?? ""),
        billing_block: String(raw.billing_block ?? ""),
        exemption_cert_no: String(raw.exemption_cert_no ?? ""),
        tax_exempt: Boolean(raw.tax_exempt),
        credit_hold: Boolean(raw.credit_hold),
      },
    }),
    applyEditPayload: (existing, displayName, values) => ({
      ...existing,
      name: displayName,
      email: optStr(values.email),
      phone: optStr(values.phone),
      payment_terms_days: intVal(values.payment_terms_days, 30),
      credit_limit: optDec(values.credit_limit),
      tax_exempt: boolVal(values.tax_exempt, false),
      exemption_cert_no: optStr(values.exemption_cert_no),
      credit_hold: boolVal(values.credit_hold, false),
      delivery_block: optStr(values.delivery_block),
      billing_block: optStr(values.billing_block),
      customer_tier: optStr(values.customer_tier),
      price_list_id: optStr(values.price_list_id),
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
      { key: "alt_bom", label: "Alt BOM", input: "text", defaultValue: "01", width: 76 },
      { key: "base_qty", label: "Base Qty", input: "decimal", defaultValue: "1", width: 88 },
      { key: "valid_from", label: "Valid From", input: "date", optional: true, width: 136 },
      { key: "valid_to", label: "Valid To", input: "date", optional: true, width: 136 },
    ],
    buildCreatePayload: ({ id, name, company, defaultPlant, values }) => ({
      id,
      company,
      plant_id: strVal(values.plant_id, defaultPlant),
      parent_item_id: name,
      revision: strVal(values.revision, "A"),
      alt_bom: strVal(values.alt_bom, "01"),
      base_qty: decVal(values.base_qty, "1"),
      ...(optStr(values.valid_from) ? { valid_from: optStr(values.valid_from) } : {}),
      ...(optStr(values.valid_to) ? { valid_to: optStr(values.valid_to) } : {}),
      lines: [],
    }),
    extractEditValues: (raw, fallbackName) => ({
      displayName: String(raw.parent_item_id ?? fallbackName),
      values: {
        plant_id: String(raw.plant_id ?? ""),
        revision: String(raw.revision ?? "A"),
        alt_bom: String(raw.alt_bom ?? "01"),
        base_qty: String(raw.base_qty ?? "1"),
        valid_from: String(raw.valid_from ?? ""),
        valid_to: String(raw.valid_to ?? ""),
      },
    }),
    applyEditPayload: (existing, displayName, values) => ({
      ...existing,
      parent_item_id: displayName,
      plant_id: strVal(values.plant_id, String(existing.plant_id ?? "")),
      revision: strVal(values.revision, String(existing.revision ?? "A")),
      alt_bom: strVal(values.alt_bom, String(existing.alt_bom ?? "01")),
      base_qty: decVal(values.base_qty, String(existing.base_qty ?? "1")),
      valid_from: optStr(values.valid_from),
      valid_to: optStr(values.valid_to),
    }),
  },

  routings: {
    codeLabel: "Routing ID",
    codePlaceholder: "RT-401-A",
    nameLabel: "Item ID",
    namePlaceholder: "PRT-MNT-401",
    extraFields: [
      { key: "plant_id", label: "Plant ID", input: "text", placeholder: "Default plant", width: 115 },
      { key: "revision", label: "Rev", input: "text", defaultValue: "A", width: 72 },
    ],
    buildCreatePayload: ({ id, name, company, defaultPlant, values }) => ({
      id,
      company,
      plant_id: strVal(values.plant_id, defaultPlant),
      item_id: name,
      revision: strVal(values.revision, "A"),
      ops: [],
    }),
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
      out[field.key] =
        typeof field.defaultValue === "string"
          ? field.defaultValue
          : field.optional
            ? ""
            : todayIsoDate();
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
    if (d.plant_mrp && typeof d.plant_mrp === "object") {
      const plantCount = Object.keys(d.plant_mrp as Record<string, unknown>).length;
      if (plantCount > 0) metaParts.push(`${plantCount} plant${plantCount === 1 ? "" : "s"}`);
    }
    if (d.material_status) metaParts.push(`Status ${String(d.material_status)}`);
    if (Array.isArray(d.lines) && d.parent_item_id) {
      metaParts.push(`${d.lines.length} component${d.lines.length === 1 ? "" : "s"}`);
    }
    if (Array.isArray(d.ops)) {
      metaParts.push(`${d.ops.length} op${d.ops.length === 1 ? "" : "s"}`);
    }
    if (d.credit_hold) metaParts.push("Credit Hold");
    if (d.customer_tier) metaParts.push(`Tier ${String(d.customer_tier)}`);
    if (d.credit_limit) metaParts.push(`Limit $${String(d.credit_limit)}`);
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

function formatSobslTag(raw: unknown): string {
  const s = String(raw ?? "").trim().toLowerCase();
  if (!s || s === "none") return "";
  if (s === "sto_transfer40" || s === "40") return "STO 40";
  if (s === "subcontract30" || s === "30") return "Sub 30";
  if (s === "phantom50" || s === "50") return "Phantom 50";
  return s.toUpperCase();
}

function pickMrpLeadDays(cfg: Record<string, unknown>): number | null {
  const proc = String(cfg.procurement_type ?? "").trim().toUpperCase();
  const sobsl = String(cfg.special_procurement ?? cfg.sobsl ?? "").trim().toLowerCase();
  const isStoTransfer = sobsl === "sto_transfer40" || sobsl === "40";
  const candidates =
    isStoTransfer || proc === "F"
      ? [cfg.planned_delivery_days, cfg.lead_time_days, cfg.in_house_production_days]
      : proc === "E"
        ? [cfg.in_house_production_days, cfg.lead_time_days, cfg.planned_delivery_days]
        : [cfg.lead_time_days, cfg.in_house_production_days, cfg.planned_delivery_days];
  let zeroSeen = false;
  for (const c of candidates) {
    if (c === undefined || c === null || String(c).trim() === "") continue;
    const n = Number(String(c).trim());
    if (!Number.isFinite(n) || n < 0) continue;
    if (n > 0) return n;
    zeroSeen = true;
  }
  return zeroSeen ? 0 : null;
}

function formatSinglePlantMrpGlance(cfg: Record<string, unknown>): string {
  const parts: string[] = [];
  const mrpType = String(cfg.mrp_type ?? "").trim().toUpperCase();
  if (mrpType) parts.push(mrpType);

  const ssRaw = cfg.safety_stock;
  if (ssRaw !== undefined && ssRaw !== null && String(ssRaw).trim() !== "") {
    const ssNum = Number(String(ssRaw).trim());
    if (Number.isFinite(ssNum)) {
      const ssLabel = Number.isInteger(ssNum) ? String(ssNum) : String(Number(ssNum.toFixed(2)));
      parts.push(`SS ${ssLabel}`);
    }
  }

  const leadDays = pickMrpLeadDays(cfg);
  if (leadDays !== null) {
    parts.push(`${leadDays}d`);
  }

  const sobsl = formatSobslTag(cfg.special_procurement ?? cfg.sobsl);
  if (sobsl) parts.push(sobsl);

  return parts.join(" · ");
}

function formatItemMrpGlance(
  raw: Record<string, unknown> | undefined,
  defaultPlant: string,
): { summary: string; lines: string[]; extraPlants: number; title?: string } {
  if (!raw) return { summary: "—", lines: [], extraPlants: 0 };
  const plantMrp =
    raw.plant_mrp && typeof raw.plant_mrp === "object"
      ? (raw.plant_mrp as Record<string, Record<string, unknown>>)
      : null;

  if (plantMrp) {
    const entries = Object.entries(plantMrp)
      .filter(([, cfg]) => Boolean(cfg && typeof cfg === "object"))
      .map(([plantId, cfg]) => ({
        plantId,
        text: formatSinglePlantMrpGlance(cfg),
      }))
      .filter((e) => e.text.length > 0)
      .sort((a, b) => {
        if (a.plantId === defaultPlant && b.plantId !== defaultPlant) return -1;
        if (b.plantId === defaultPlant && a.plantId !== defaultPlant) return 1;
        return a.plantId.localeCompare(b.plantId, undefined, { numeric: true });
      });

    if (entries.length > 0) {
      const fullTitle = entries.map((e) => `${e.plantId}: ${e.text}`).join(" | ");
      if (entries.length === 1) {
        return {
          summary: entries[0].text,
          lines: [entries[0].text],
          extraPlants: 0,
          title: fullTitle,
        };
      }
      const labeled = entries.map((e) => `${e.plantId}: ${e.text}`);
      const visibleLines = labeled.slice(0, 2);
      const extraPlants = Math.max(0, entries.length - visibleLines.length);
      return {
        summary: labeled.join(" / "),
        lines: visibleLines,
        extraPlants,
        title: fullTitle,
      };
    }
  }

  const topLevel = formatSinglePlantMrpGlance(raw);
  return {
    summary: topLevel || "—",
    lines: topLevel ? [topLevel] : [],
    extraPlants: 0,
    title: topLevel || undefined,
  };
}

export function MasterDataView() {
  const {
    activeTenant,
    activeTenantProfile,
    tenants,
    hanaMeta,
    showAllWorkspaces,
    setShowAllWorkspaces,
    isLiveServerConnected,
    liveAuthenticated,
    inspect,
    navigate,
    pushToast,
    reportApiError,
  } = useAppState();
  const caps = useCapabilities();
  const queryClient = useQueryClient();

  const openWorkOrderInShopFloor = (woId?: string) => {
    emitNavHints({
      "bomcad.mes.viewMode": "table",
      ...(woId
        ? {
            "bomcad.mes.focusWorkOrderId": woId,
            "bomcad.mes.focusWoId": woId,
          }
        : {}),
    });
    navigate("ops.mes");
  };

  const canIssuePurchaseOrder =
    !isLiveServerConnected || caps.is_admin || caps.can_approve_po || caps.can_manage_procurement;

  const canTabAction = (tab: MasterViewTab, action: MasterWriteAction): boolean => {
    if (tab === "work-orders") {
      return false;
    }
    if (!isLiveServerConnected || caps.is_admin) return true;
    switch (tab) {
      case "items":
        return action === "update"
          ? caps.can_edit_engineering_master || caps.can_edit_planning_params
          : caps.can_edit_engineering_master;
      case "boms":
      case "routings":
        return caps.can_edit_engineering_master;
      case "work-centers":
        return caps.can_edit_planning_params || caps.can_edit_engineering_master;
      case "requisitions":
        return (
          caps.can_create_requisition ||
          caps.can_edit_planning_params ||
          caps.can_manage_procurement ||
          caps.can_edit_engineering_master
        );
      case "planned-orders":
        return caps.can_edit_planning_params;
      case "bins":
        return caps.can_post_stock || caps.can_edit_planning_params;
      case "vendors":
        return caps.can_manage_procurement || caps.can_manage_finance_master;
      case "purchase-orders":
        return action === "archive" || action === "restore"
          ? caps.can_manage_procurement || caps.can_approve_po
          : caps.can_manage_procurement ||
              caps.can_approve_po ||
              caps.can_edit_planning_params ||
              caps.can_create_draft_po;
      case "customers":
      case "sales-orders":
      case "quotes":
        return caps.can_write_sales || caps.can_manage_finance_master;
      case "service-items":
        return (
          caps.can_edit_engineering_master ||
          caps.can_write_sales ||
          caps.can_manage_procurement ||
          caps.can_manage_finance_master
        );
      case "accounts":
      case "companies":
      case "plants":
      case "fixed-assets":
      case "loans":
      case "tax-profiles":
      case "recurring-schedules":
      case "bank-connections":
        return caps.can_manage_finance_master || caps.can_post_journal;
      default:
        return false;
    }
  };

  const activeTenantObj = useMemo(
    () => tenants.find((t) => t.slug === activeTenant),
    [tenants, activeTenant],
  );
  const activeCompany = activeTenantObj?.companies?.[0] ?? "US01";

  const profileConfig = useMemo(
    () =>
      getProfileConfig(activeTenantProfile, {
        isLive: isLiveServerConnected,
        hasHanaSandbox: hanaMeta.active,
        isOfflineHanaTenant: isHanaSandboxTenant(activeTenant),
        showAllWorkspaces,
      }),
    [activeTenantProfile, isLiveServerConnected, hanaMeta.active, activeTenant, showAllWorkspaces],
  );
  const isAgFarmFocused = profileConfig.profile === "ag_farm" && !showAllWorkspaces;

  const visibleTabs = useMemo<Array<{ slug: MasterViewTab; label: string }>>(
    () => (isAgFarmFocused ? AG_FARM_TABS : OPS_MASTER_TABS),
    [isAgFarmFocused],
  );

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

  const vendorsQuery = useQuery({
    queryKey: ["master", activeTenant, "vendors"],
    queryFn: () => bomcadApi.listMaster<VendorRecord>(activeTenant, "vendors", { include_archived: false }),
    enabled: liveAuthenticated,
    retry: false,
  });

  const workCentersQuery = useQuery({
    queryKey: ["master", activeTenant, "work-centers"],
    queryFn: () => bomcadApi.listMaster<WorkCenterRecord>(activeTenant, "work-centers", { include_archived: false }),
    enabled: liveAuthenticated,
    retry: false,
  });

  const priceListsQuery = useQuery({
    queryKey: ["sales-price-lists", activeTenant, activeCompany],
    queryFn: () => bomcadApi.listSalesPriceLists(activeTenant, activeCompany),
    enabled: liveAuthenticated,
    retry: false,
  });

  const plantsList = useMemo<PlantRecord[]>(
    () => (plantsQuery.data?.items ?? []).filter((p) => !p.archived).map((p) => p.data),
    [plantsQuery.data],
  );
  const tenantPlants = (activeTenantObj as (typeof activeTenantObj & { plants?: string[] }) | undefined)?.plants;
  const liveFirstPlant = plantsQuery.data?.items?.find((p) => !p.archived)?.id;
  const defaultPlant = tenantPlants?.[0] ?? liveFirstPlant ?? "P100";

  const catalogItems = useMemo<ItemRecord[]>(
    () => (catalogItemsQuery.data?.items ?? []).filter((i) => !i.archived).map((i) => i.data),
    [catalogItemsQuery.data],
  );
  const vendorsList = useMemo<VendorRecord[]>(
    () => (vendorsQuery.data?.items ?? []).filter((v) => !v.archived).map((v) => v.data),
    [vendorsQuery.data],
  );
  const workCentersList = useMemo<WorkCenterRecord[]>(
    () => (workCentersQuery.data?.items ?? []).filter((w) => !w.archived).map((w) => w.data),
    [workCentersQuery.data],
  );
  const priceLists = useMemo<SalesPriceListDto[]>(
    () => priceListsQuery.data?.price_lists ?? [],
    [priceListsQuery.data],
  );

  const [activeTab, setActiveTab] = useState<MasterViewTab>("items");
  const [createDrawerOpen, setCreateDrawerOpen] = useState(false);
  const [pendingFocusId, setPendingFocusId] = useState<string | null>(null);
  const [pendingOpenMm02, setPendingOpenMm02] = useState(false);

  const isAccountsTab = activeTab === "accounts";
  const kind: MasterEntitySlug = isAccountsTab ? "customers" : activeTab;
  const canCreateCurrentTab = canTabAction(activeTab, "create");
  const canUpdateCurrentTab = canTabAction(activeTab, "update");
  const canArchiveCurrentTab = canTabAction(activeTab, "archive");
  const canRestoreCurrentTab = canTabAction(activeTab, "restore");
  const canUpdateRow = (row: MasterRow): boolean => {
    if (!canUpdateCurrentTab) return false;
    if (kind === "purchase-orders" && !canIssuePurchaseOrder) {
      return row.status.toLowerCase() === "draft";
    }
    return true;
  };
  const isOrderKind = !isAccountsTab && (kind === "sales-orders" || kind === "purchase-orders");
  const isBomKind = !isAccountsTab && kind === "boms";
  const isRoutingKind = !isAccountsTab && kind === "routings";
  const isCustomerKind = !isAccountsTab && kind === "customers";
  const isItemsKind = !isAccountsTab && kind === "items";

  const [previewRowsByKind, setPreviewRowsByKind] =
    useState<Record<MasterEntitySlug, MasterRow[]>>(DEMO_MASTER_ROWS);
  const [previewAccounts, setPreviewAccounts] = useState<AccountMasterRow[]>(DEMO_ACCOUNTS_SEED);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [newCode, setNewCode] = useState("");
  const [newName, setNewName] = useState("");
  const [extraValues, setExtraValues] = useState<Record<string, string | boolean>>(() =>
    defaultFieldValuesForKind("items", defaultPlant),
  );
  const [createOrderLines, setCreateOrderLines] = useState<OrderLineDraft[]>(() => [createEmptyOrderLine(10)]);
  const [createBomLines, setCreateBomLines] = useState<BomLineDraft[]>(() => [createEmptyBomLine(10)]);
  const [createRoutingOps, setCreateRoutingOps] = useState<RoutingOpDraft[]>(() => [createEmptyRoutingOp(10)]);
  const [createCustomerExtra, setCreateCustomerExtra] = useState<CustomerExtraDraft>(() => createEmptyCustomerExtra());
  const [showCreateCustomerDetails, setShowCreateCustomerDetails] = useState(false);

  // MM01 / MM02 Tabbed Material Master Modal state
  const [mm02Modal, setMm02Modal] = useState<{
    open: boolean;
    mode: "create" | "edit";
    row: MasterRow | null;
  }>({ open: false, mode: "create", row: null });

  // Edit Drawer state (typed fields + structured line editors + optional raw JSON editor)
  const [editingRow, setEditingRow] = useState<MasterRow | null>(null);
  const [editName, setEditName] = useState("");
  const [editValues, setEditValues] = useState<Record<string, string | boolean>>({});
  const [editOrderLines, setEditOrderLines] = useState<OrderLineDraft[]>([]);
  const [editBomLines, setEditBomLines] = useState<BomLineDraft[]>([]);
  const [editRoutingOps, setEditRoutingOps] = useState<RoutingOpDraft[]>([]);
  const [editCustomerExtra, setEditCustomerExtra] = useState<CustomerExtraDraft>(() => createEmptyCustomerExtra());
  const [editJsonMode, setEditJsonMode] = useState(false);
  const [editJsonText, setEditJsonText] = useState("");

  // Accounts tab state
  const [newAcctCode, setNewAcctCode] = useState("");
  const [newAcctName, setNewAcctName] = useState("");
  const [newAcctType, setNewAcctType] = useState("expense");
  const [newAcctRole, setNewAcctRole] = useState("");
  const [newAcctTaxHint, setNewAcctTaxHint] = useState("");
  const [editingAccount, setEditingAccount] = useState<AccountMasterRow | null>(null);
  const [editAcctName, setEditAcctName] = useState("");
  const [editAcctRole, setEditAcctRole] = useState("");
  const [editAcctTaxHint, setEditAcctTaxHint] = useState("");
  const [editAcctActive, setEditAcctActive] = useState(true);

  // Reactive navigation hints (`⌘K` MM02/CS02/CA02, live SKU click, or `"Edit BOM"` button)
  useNavHintListener(() => {
    const hintKind = consumeNavHint("bomcad.master.kind");
    if (hintKind === "accounts") {
      setActiveTab("accounts");
    } else if (hintKind && MASTER_ENTITY_KINDS.some((k) => k.slug === hintKind)) {
      setActiveTab(hintKind as MasterEntitySlug);
    }
    const focus = consumeNavHint("bomcad.master.focusId");
    if (focus) {
      setPendingFocusId(focus);
    }
    const openMm02 = consumeNavHint("bomcad.master.openMm02");
    if (openMm02 === "1" || openMm02 === "true") {
      setActiveTab("items");
      setPendingOpenMm02(true);
    }
  });

  // Enforce ag_farm focused tab list when Show All Workspaces is off
  useEffect(() => {
    if (isAgFarmFocused && !AG_FARM_TABS.some((t) => t.slug === activeTab)) {
      setActiveTab("customers");
      setSelectedId(null);
      setEditingRow(null);
    }
  }, [isAgFarmFocused, activeTab]);

  useEffect(() => {
    if (isAccountsTab) return;
    setExtraValues(defaultFieldValuesForKind(kind, defaultPlant));
    setCreateOrderLines([createEmptyOrderLine(10)]);
    setCreateBomLines([createEmptyBomLine(10)]);
    setCreateRoutingOps([createEmptyRoutingOp(10)]);
    setCreateCustomerExtra(createEmptyCustomerExtra());
    setShowCreateCustomerDetails(false);
  }, [kind, defaultPlant, isAccountsTab]);

  const masterQuery = useQuery({
    queryKey: ["master", activeTenant, kind],
    queryFn: () => bomcadApi.listMaster(activeTenant, kind, { include_archived: true }),
    enabled: liveAuthenticated && !isAccountsTab,
    retry: false,
  });

  const accountsQuery = useQuery({
    queryKey: ["master-accounts", activeTenant, activeCompany],
    queryFn: () => bomcadApi.listAccounts(activeTenant, activeCompany),
    enabled: liveAuthenticated && isAccountsTab,
    retry: false,
  });

  useQueryErrorToast(`Master data (${activeTab})`, isAccountsTab ? accountsQuery.error : masterQuery.error, liveAuthenticated);

  const currentTabMeta =
    visibleTabs.find((t) => t.slug === activeTab) ??
    MASTER_ENTITY_KINDS.find((k) => k.slug === activeTab) ??
    { slug: activeTab, label: activeTab === "accounts" ? "Accounts" : "Records" };
  const currentSchema = ENTITY_FORM_SCHEMA[kind];

  const rows = useMemo<MasterRow[]>(() => {
    if (isAccountsTab) return [];
    if (isLiveServerConnected) {
      if (masterQuery.data?.items) {
        return normalizeLiveMasterItems(masterQuery.data.items);
      }
      return [];
    }
    return previewRowsByKind[kind] ?? [];
  }, [isAccountsTab, isLiveServerConnected, masterQuery.data, previewRowsByKind, kind]);

  const accountRows = useMemo<AccountMasterRow[]>(() => {
    if (!isAccountsTab) return [];
    if (isLiveServerConnected) {
      const list = accountsQuery.data?.accounts ?? [];
      return list.map((a) => ({
        code: String(a.code ?? ""),
        name: String(a.name ?? ""),
        account_type: String(a.account_type ?? "expense"),
        role: String(a.role ?? ""),
        tax_line_hint: String(a.tax_line_hint ?? ""),
        parent_code: String(a.parent_code ?? ""),
        is_active: a.is_active !== false,
        rawData: a,
      }));
    }
    return previewAccounts;
  }, [isAccountsTab, isLiveServerConnected, accountsQuery.data, previewAccounts]);

  const openEditDrawer = (row: MasterRow) => {
    if (kind === "work-orders") return;
    if (kind === "items") {
      setMm02Modal({ open: true, mode: "edit", row });
      return;
    }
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
    if (kind === "boms") {
      const existingBomLines = extractBomLinesFromRaw(raw);
      setEditBomLines(existingBomLines.length > 0 ? existingBomLines : [createEmptyBomLine(10)]);
    } else {
      setEditBomLines([]);
    }
    if (kind === "routings") {
      const existingOps = extractRoutingOpsFromRaw(raw);
      setEditRoutingOps(existingOps.length > 0 ? existingOps : [createEmptyRoutingOp(10)]);
    } else {
      setEditRoutingOps([]);
    }
    if (kind === "customers") {
      setEditCustomerExtra(extractCustomerExtraFromRaw(raw));
    } else {
      setEditCustomerExtra(createEmptyCustomerExtra());
    }
    setEditJsonText(JSON.stringify(raw, null, 2));
  };

  // Focus and open BOM/Item when jumped from MaterialsBomView ("Edit BOM") or CommandPalette (MM02)
  useEffect(() => {
    if (isAccountsTab || rows.length === 0) return;
    if (pendingFocusId) {
      const match = rows.find((r) => r.id === pendingFocusId || r.code === pendingFocusId);
      if (match) {
        setSelectedId(match.id);
        if (pendingOpenMm02 && kind === "items") {
          setMm02Modal({ open: true, mode: "edit", row: match });
          setPendingOpenMm02(false);
        } else if (kind === "boms" || kind === "items") {
          openEditDrawer(match);
          if (kind === "items") setPendingOpenMm02(false);
        }
        setPendingFocusId(null);
      }
    } else if (pendingOpenMm02 && kind === "items") {
      const firstRow = rows[0];
      if (firstRow) {
        setSelectedId(firstRow.id);
        setMm02Modal({ open: true, mode: "edit", row: firstRow });
      }
      setPendingOpenMm02(false);
    }
  }, [pendingFocusId, pendingOpenMm02, rows, kind, isAccountsTab]);

  const buildStructuredEditPayload = (
    base: Record<string, unknown>,
    displayName: string,
    values: Record<string, string | boolean>,
  ): Record<string, unknown> => {
    const editedPayload = currentSchema.applyEditPayload(base, displayName, values, defaultPlant);
    if (kind === "sales-orders" || kind === "purchase-orders") {
      const builtLines = buildOrderLinesPayload(editOrderLines, kind);
      return {
        ...editedPayload,
        lines: builtLines.length > 0 ? builtLines : Array.isArray(base.lines) ? base.lines : [],
      };
    }
    if (kind === "boms") {
      return {
        ...editedPayload,
        lines: buildBomLinesPayload(editBomLines),
      };
    }
    if (kind === "routings") {
      return {
        ...editedPayload,
        ops: buildRoutingOpsPayload(editRoutingOps),
      };
    }
    if (kind === "customers") {
      return applyCustomerExtraToPayload(editedPayload, editCustomerExtra);
    }
    return editedPayload;
  };

  const handleCreate = async (e: React.FormEvent) => {
    e.preventDefault();
    if (isAccountsTab || !newName.trim()) return;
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
    let payload: Record<string, unknown> = basePayload;
    if (kind === "sales-orders" || kind === "purchase-orders") {
      payload = {
        ...basePayload,
        ...(kind === "purchase-orders" && !canIssuePurchaseOrder ? { status: "draft" } : {}),
        lines: buildOrderLinesPayload(createOrderLines, kind),
      };
    } else if (kind === "boms") {
      payload = { ...basePayload, lines: buildBomLinesPayload(createBomLines) };
    } else if (kind === "routings") {
      payload = { ...basePayload, ops: buildRoutingOpsPayload(createRoutingOps) };
    } else if (kind === "customers") {
      payload = applyCustomerExtraToPayload(basePayload, createCustomerExtra);
    }

    if (isLiveServerConnected) {
      try {
        await bomcadApi.createMaster(activeTenant, kind, payload);
        await queryClient.invalidateQueries({ queryKey: ["master", activeTenant, kind] });
        setNewCode("");
        setNewName("");
        setExtraValues(defaultFieldValuesForKind(kind, defaultPlant));
        setCreateOrderLines([createEmptyOrderLine(10)]);
        setCreateBomLines([createEmptyBomLine(10)]);
        setCreateRoutingOps([createEmptyRoutingOp(10)]);
        setCreateCustomerExtra(createEmptyCustomerExtra());
        setCreateDrawerOpen(false);
        pushToast({ tone: "ok", title: `Created ${currentTabMeta.label} record ${code}` });
      } catch (err) {
        reportApiError(`Create ${currentTabMeta.label}`, err);
      }
      return;
    }

    const created: MasterRow = {
      id: code,
      code,
      name: newName.trim(),
      status: kind === "purchase-orders" && !canIssuePurchaseOrder ? "draft" : "active",
      version: 1,
      meta: `Company ${activeCompany}`,
      rawData: payload,
    };
    setPreviewRowsByKind((prev) => ({ ...prev, [kind]: [created, ...(prev[kind] ?? [])] }));
    setNewCode("");
    setNewName("");
    setCreateOrderLines([createEmptyOrderLine(10)]);
    setCreateBomLines([createEmptyBomLine(10)]);
    setCreateRoutingOps([createEmptyRoutingOp(10)]);
    setCreateCustomerExtra(createEmptyCustomerExtra());
    setCreateDrawerOpen(false);
    pushToast({ tone: "ok", title: `Created ${currentTabMeta.label} record ${code}` });
  };

  const handleSubmitMm02 = async (payload: Record<string, unknown>, mode: "create" | "edit") => {
    const partId = String(payload.id ?? payload.sku ?? `PRT-${rows.length + 1}`);
    const partName = String(payload.name ?? partId);
    if (isLiveServerConnected) {
      try {
        if (mode === "create") {
          await bomcadApi.createMaster(activeTenant, "items", payload);
          pushToast({ tone: "ok", title: `Created material ${partId}` });
        } else if (mm02Modal.row) {
          await bomcadApi.updateMaster(
            activeTenant,
            "items",
            mm02Modal.row.id,
            mm02Modal.row.version,
            payload,
          );
          pushToast({
            tone: "ok",
            title: `Updated material ${mm02Modal.row.id}`,
          });
        }
        await Promise.all([
          queryClient.invalidateQueries({ queryKey: ["master", activeTenant, "items"] }),
          queryClient.invalidateQueries({ queryKey: ["mrp-md04", activeTenant] }),
          queryClient.invalidateQueries({ queryKey: ["mrp-md07", activeTenant] }),
        ]);
        setMm02Modal({ open: false, mode: "create", row: null });
      } catch (err) {
        reportApiError(mode === "create" ? `Create material ${partId}` : `Update material ${partId}`, err);
        throw err;
      }
      return;
    }

    const plantCount =
      payload.plant_mrp && typeof payload.plant_mrp === "object"
        ? Object.keys(payload.plant_mrp as Record<string, unknown>).length
        : 0;
    const meta = `Co ${activeCompany} · ${String(payload.kind ?? "manufactured")} · ${String(payload.base_unit ?? "ea")}${plantCount > 0 ? ` · ${plantCount} plant${plantCount === 1 ? "" : "s"}` : ""}`;
    if (mode === "create") {
      const created: MasterRow = {
        id: partId,
        code: String(payload.sku ?? partId),
        name: partName,
        status: "active",
        version: 1,
        meta,
        rawData: payload,
      };
      setPreviewRowsByKind((prev) => ({ ...prev, items: [created, ...(prev.items ?? [])] }));
      pushToast({ tone: "ok", title: `Created material ${partId}` });
    } else if (mm02Modal.row) {
      const targetId = mm02Modal.row.id;
      setPreviewRowsByKind((prev) => ({
        ...prev,
        items: (prev.items ?? []).map((r) =>
          r.id === targetId
            ? { ...r, code: String(payload.sku ?? r.code), name: partName, version: r.version + 1, meta, rawData: payload }
            : r,
        ),
      }));
      pushToast({ tone: "ok", title: `Updated material ${targetId}` });
    }
    setMm02Modal({ open: false, mode: "create", row: null });
  };

  const handleCreateAccount = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!newAcctCode.trim() || !newAcctName.trim()) return;
    const code = newAcctCode.trim();
    const name = newAcctName.trim();
    const body = {
      code,
      company: activeCompany,
      name,
      account_type: newAcctType,
      ...(newAcctRole.trim() ? { role: newAcctRole.trim() } : {}),
      ...(newAcctTaxHint.trim() ? { tax_line_hint: newAcctTaxHint.trim() } : {}),
      is_active: true,
    };
    if (isLiveServerConnected) {
      try {
        await apiRequest(`/tenants/${encodeURIComponent(activeTenant)}/master/accounts`, {
          method: "POST",
          body,
        });
        await queryClient.invalidateQueries({ queryKey: ["master-accounts", activeTenant, activeCompany] });
        setNewAcctCode("");
        setNewAcctName("");
        setNewAcctRole("");
        setNewAcctTaxHint("");
        pushToast({ tone: "ok", title: `Saved account ${code} · ${name}` });
      } catch (err) {
        reportApiError(`Save account ${code}`, err);
      }
      return;
    }

    const row: AccountMasterRow = {
      code,
      name,
      account_type: newAcctType,
      role: newAcctRole.trim(),
      tax_line_hint: newAcctTaxHint.trim(),
      parent_code: "",
      is_active: true,
      rawData: body,
    };
    setPreviewAccounts((prev) => [row, ...prev.filter((a) => a.code !== code)]);
    setNewAcctCode("");
    setNewAcctName("");
    setNewAcctRole("");
    setNewAcctTaxHint("");
    pushToast({ tone: "ok", title: `Saved account ${code} · ${name}` });
  };

  const handleSaveAccountEdit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!editingAccount || !editAcctName.trim()) return;
    if (isLiveServerConnected) {
      try {
        await bomcadApi.updateBooksAccount(activeTenant, {
          company: activeCompany,
          code: editingAccount.code,
          name: editAcctName.trim(),
          role: editAcctRole.trim() || undefined,
          tax_line_hint: editAcctTaxHint.trim() || null,
          active: editAcctActive,
        });
        await queryClient.invalidateQueries({ queryKey: ["master-accounts", activeTenant, activeCompany] });
        pushToast({ tone: "ok", title: `Updated account ${editingAccount.code}` });
        setEditingAccount(null);
      } catch (err) {
        reportApiError(`Update account ${editingAccount.code}`, err);
      }
      return;
    }
    setPreviewAccounts((prev) =>
      prev.map((a) =>
        a.code === editingAccount.code
          ? {
              ...a,
              name: editAcctName.trim(),
              role: editAcctRole.trim(),
              tax_line_hint: editAcctTaxHint.trim(),
              is_active: editAcctActive,
            }
          : a,
      ),
    );
    pushToast({ tone: "ok", title: `Updated account ${editingAccount.code}` });
    setEditingAccount(null);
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
            payloadToSave.parent_item_id ??
            payloadToSave.item_id ??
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
      payloadToSave = buildStructuredEditPayload(base, editName.trim(), editValues);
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
          title: `Updated ${editingRow.id}`,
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
      title: `Updated ${editingRow.id}`,
    });
    setEditingRow(null);
  };

  const handleArchive = async (row: MasterRow) => {
    if (kind === "work-orders") return;
    if (isLiveServerConnected) {
      try {
        await bomcadApi.archiveMaster(activeTenant, kind, row.id, row.version);
        await queryClient.invalidateQueries({ queryKey: ["master", activeTenant, kind] });
        pushToast({
          tone: "info",
          title: `Archived ${row.id}`,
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
      title: `Archived ${row.id}`,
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
          title: `Restored ${row.id}`,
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
      title: `Restored ${row.id}`,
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
      kind === "items"
        ? {
            id: "mrp_summary",
            header: "MRP",
            accessorFn: (row) => formatItemMrpGlance(row.rawData, defaultPlant).summary,
            cell: ({ row }) => {
              const glance = formatItemMrpGlance(row.original.rawData, defaultPlant);
              if (glance.lines.length <= 1) {
                return (
                  <span
                    className="mono"
                    style={{
                      fontSize: "var(--text-xs)",
                      color: glance.summary === "—" ? "var(--text-muted)" : "var(--text-secondary)",
                      whiteSpace: "nowrap",
                    }}
                    title={glance.title}
                    data-testid={`md-item-mrp-${row.original.id}`}
                  >
                    {glance.summary}
                  </span>
                );
              }
              return (
                <div
                  className="mono"
                  style={{
                    display: "inline-flex",
                    flexDirection: "column",
                    gap: 1,
                    fontSize: "var(--text-xs)",
                    lineHeight: 1.35,
                    color: "var(--text-secondary)",
                    whiteSpace: "nowrap",
                  }}
                  title={glance.title}
                  data-testid={`md-item-mrp-${row.original.id}`}
                >
                  {glance.lines.map((line) => (
                    <span key={line}>{line}</span>
                  ))}
                  {glance.extraPlants > 0 && (
                    <span style={{ color: "var(--text-muted)" }}>
                      +{glance.extraPlants} plant{glance.extraPlants === 1 ? "" : "s"}
                    </span>
                  )}
                </div>
              );
            },
          }
        : {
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
        accessorKey: "status",
        header: "Status",
        cell: ({ row }) => (
          <span
            className={`badge ${row.original.status === "archived" ? "badge-neutral" : "badge-green"}`}
          >
            {formatStatusLabel(row.original.status)}
          </span>
        ),
      },
      {
        id: "actions",
        header: "Actions",
        meta: { align: "right" },
        cell: ({ row }) =>
          kind === "work-orders" ? (
            <div onClick={(e) => e.stopPropagation()}>
              <button
                type="button"
                className="btn btn-ghost"
                style={{ padding: "3px 8px", fontSize: "var(--text-xs)", whiteSpace: "nowrap" }}
                data-testid={`md-manage-wo-btn-${row.original.id}`}
                onClick={() => openWorkOrderInShopFloor(row.original.id)}
              >
                Manage in Work Orders →
              </button>
            </div>
          ) : row.original.status !== "archived" ? (
            <div onClick={(e) => e.stopPropagation()}>
              <RowActionMenu
                primary={
                  canUpdateRow(row.original)
                    ? {
                        label:
                          kind === "items"
                            ? caps.can_edit_engineering_master || !isLiveServerConnected
                              ? "Edit"
                              : "Edit MRP"
                            : "Edit",
                        testId: `md-edit-btn-${row.original.id}`,
                        onClick: () => openEditDrawer(row.original),
                      }
                    : undefined
                }
                overflow={
                  canArchiveCurrentTab
                    ? [
                        {
                          label: "Archive record",
                          tone: "danger",
                          testId: `md-archive-btn-${row.original.id}`,
                          onClick: () => void handleArchive(row.original),
                        },
                      ]
                    : []
                }
                menuLabel={`Actions for ${row.original.id}`}
              />
            </div>
          ) : (
            <div onClick={(e) => e.stopPropagation()}>
              <RowActionMenu
                primary={
                  canRestoreCurrentTab
                    ? {
                        label: "Restore",
                        testId: `md-restore-btn-${row.original.id}`,
                        onClick: () => void handleRestore(row.original),
                      }
                    : undefined
                }
                menuLabel={`Actions for ${row.original.id}`}
              />
            </div>
          ),
      },
    ],
    [
      kind,
      defaultPlant,
      isLiveServerConnected,
      activeTenant,
      activeCompany,
      canUpdateCurrentTab,
      canArchiveCurrentTab,
      canRestoreCurrentTab,
      canIssuePurchaseOrder,
      caps.can_edit_engineering_master,
      navigate,
    ],
  );

  const accountColumns = useMemo<ColumnDef<AccountMasterRow, unknown>[]>(
    () => [
      {
        accessorKey: "code",
        header: "Code",
        cell: ({ row }) => (
          <span className="mono" style={{ fontWeight: 700 }}>
            {row.original.code}
          </span>
        ),
      },
      { accessorKey: "name", header: "Account Name" },
      {
        accessorKey: "account_type",
        header: "Type",
        cell: ({ row }) => <span className="badge badge-neutral">{formatEnumLabel(row.original.account_type)}</span>,
      },
      {
        accessorKey: "role",
        header: "Role",
        cell: ({ row }) => (
          <span style={{ color: "var(--text-secondary)" }}>
            {row.original.role ? formatAccountRole(row.original.role) : "—"}
          </span>
        ),
      },
      {
        accessorKey: "tax_line_hint",
        header: "Tax Line",
        cell: ({ row }) => (
          <span style={{ color: "var(--text-secondary)" }}>{row.original.tax_line_hint || "—"}</span>
        ),
      },
      {
        accessorKey: "is_active",
        header: "Status",
        cell: ({ row }) => (
          <span className={`badge ${row.original.is_active ? "badge-green" : "badge-neutral"}`}>
            {row.original.is_active ? "Active" : "Inactive"}
          </span>
        ),
      },
      {
        id: "actions",
        header: "Actions",
        meta: { align: "right" },
        cell: ({ row }) => (
          <div onClick={(e) => e.stopPropagation()}>
            <RowActionMenu
              primary={
                canUpdateCurrentTab
                  ? {
                      label: "Edit",
                      testId: `md-edit-account-${row.original.code}`,
                      onClick: () => {
                        setEditingAccount(row.original);
                        setEditAcctName(row.original.name);
                        setEditAcctRole(row.original.role);
                        setEditAcctTaxHint(row.original.tax_line_hint);
                        setEditAcctActive(row.original.is_active);
                      },
                    }
                  : undefined
              }
              menuLabel={`Actions for account ${row.original.code}`}
            />
          </div>
        ),
      },
    ],
    [canUpdateCurrentTab],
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
            data-testid={inputId}
            type="checkbox"
            checked={Boolean(values[field.key])}
            onChange={(e) => setValues((prev) => ({ ...prev, [field.key]: e.target.checked }))}
          />
          <span>{field.label}</span>
        </label>
      );
    }

    if (field.input === "select") {
      const curVal = String(values[field.key] ?? "");
      const opts = field.options ?? [];
      const hasCurVal = curVal === "" || opts.some((opt) => opt.value === curVal);
      return (
        <div key={field.key} className="field" style={{ width: field.width ?? 140 }}>
          <label htmlFor={inputId}>{field.label}</label>
          <select
            id={inputId}
            data-testid={inputId}
            className="select"
            value={curVal}
            onChange={(e) => setValues((prev) => ({ ...prev, [field.key]: e.target.value }))}
          >
            {!hasCurVal && <option value={curVal}>{curVal}</option>}
            {opts.map((opt) => (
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
          data-testid={inputId}
          type={field.input === "date" ? "date" : field.input === "number" ? "number" : "text"}
          list={field.datalistId}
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
          <span>Add Line</span>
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

  const renderBomLinesEditor = (
    lines: BomLineDraft[],
    setLines: React.Dispatch<React.SetStateAction<BomLineDraft[]>>,
    prefix: "create" | "edit",
  ) => (
    <div
      data-testid={`md-${prefix}-bom-lines`}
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
          BOM Components (CS02) · {lines.length} line{lines.length === 1 ? "" : "s"}
        </span>
        <button
          type="button"
          className="btn"
          data-testid={`md-${prefix}-add-bom-line-btn`}
          onClick={() =>
            setLines((prev) => [
              ...prev,
              createEmptyBomLine((prev[prev.length - 1]?.line_no ?? 0) + 10),
            ])
          }
        >
          <Plus size={12} />
          <span>Add Component</span>
        </button>
      </div>
      <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
        {lines.map((line, idx) => (
          <div
            key={`${prefix}-bom-line-${idx}`}
            style={{
              display: "grid",
              gridTemplateColumns: "minmax(68px, 0.55fr) 1.55fr 0.65fr 0.72fr 0.65fr 1.05fr 1.05fr auto",
              gap: 6,
              alignItems: "end",
            }}
          >
            <div className="field">
              <label>Line</label>
              <input
                type="number"
                className="input mono num"
                value={line.line_no}
                onChange={(e) =>
                  setLines((prev) =>
                    prev.map((l, i) =>
                      i === idx ? { ...l, line_no: Math.max(1, Number.parseInt(e.target.value, 10) || (idx + 1) * 10) } : l,
                    ),
                  )
                }
              />
            </div>
            <div className="field">
              <label>Component Part ID</label>
              <input
                className="input mono"
                list="md-catalog-item-options"
                data-testid={`md-${prefix}-bom-comp-${idx}`}
                placeholder="Start typing part ID..."
                value={line.component_item_id}
                onChange={(e) => {
                  const val = e.target.value;
                  const matched = catalogItems.find((it) => it.id === val || it.sku === val);
                  setLines((prev) =>
                    prev.map((l, i) =>
                      i === idx
                        ? {
                            ...l,
                            component_item_id: val,
                            ...(matched && matched.base_unit ? { unit: matched.base_unit.toLowerCase() } : {}),
                          }
                        : l,
                    ),
                  );
                }}
              />
            </div>
            <div className="field">
              <label>Qty Per</label>
              <input
                className="input mono num"
                data-testid={`md-${prefix}-bom-qty-${idx}`}
                value={line.qty_per}
                onChange={(e) =>
                  setLines((prev) =>
                    prev.map((l, i) => (i === idx ? { ...l, qty_per: e.target.value } : l)),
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
              <label>Scrap %</label>
              <input
                className="input mono num"
                value={line.component_scrap_pct}
                onChange={(e) =>
                  setLines((prev) =>
                    prev.map((l, i) => (i === idx ? { ...l, component_scrap_pct: e.target.value } : l)),
                  )
                }
              />
            </div>
            <div className="field">
              <label>Effective From</label>
              <input
                type="date"
                className="input mono"
                value={line.effective_from}
                onChange={(e) =>
                  setLines((prev) =>
                    prev.map((l, i) => (i === idx ? { ...l, effective_from: e.target.value } : l)),
                  )
                }
              />
            </div>
            <div className="field">
              <label>Effective To</label>
              <input
                type="date"
                className="input mono"
                value={line.effective_to}
                onChange={(e) =>
                  setLines((prev) =>
                    prev.map((l, i) => (i === idx ? { ...l, effective_to: e.target.value } : l)),
                  )
                }
              />
            </div>
            <button
              type="button"
              className="btn btn-icon btn-ghost"
              title="Remove component"
              aria-label={`Remove BOM component ${idx + 1}`}
              onClick={() =>
                setLines((prev) => (prev.length <= 1 ? [createEmptyBomLine(10)] : prev.filter((_, i) => i !== idx)))
              }
            >
              <Trash2 size={13} />
            </button>
          </div>
        ))}
      </div>
    </div>
  );

  const renderRoutingOpsEditor = (
    ops: RoutingOpDraft[],
    setOps: React.Dispatch<React.SetStateAction<RoutingOpDraft[]>>,
    prefix: "create" | "edit",
  ) => (
    <div
      data-testid={`md-${prefix}-routing-ops`}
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
          Routing Operations (CA02) · {ops.length} step{ops.length === 1 ? "" : "s"}
        </span>
        <button
          type="button"
          className="btn"
          data-testid={`md-${prefix}-add-routing-op-btn`}
          onClick={() =>
            setOps((prev) => {
              const lastSeq = intVal(prev[prev.length - 1]?.op_seq, 0);
              return [...prev, createEmptyRoutingOp(lastSeq + 10)];
            })
          }
        >
          <Plus size={12} />
          <span>Add Operation</span>
        </button>
      </div>
      <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
        {ops.map((op, idx) => (
          <div
            key={`${prefix}-op-${idx}`}
            style={{
              display: "flex",
              flexDirection: "column",
              gap: 6,
              padding: "8px 10px",
              borderRadius: "var(--radius-sm)",
              border: "1px solid var(--border-hairline)",
              background: "var(--bg-subtle)",
            }}
          >
            <div
              style={{
                display: "grid",
                gridTemplateColumns: "0.55fr 1.6fr 1.25fr 0.8fr 0.85fr auto auto",
                gap: 6,
                alignItems: "end",
              }}
            >
              <div className="field">
                <label>Seq</label>
                <input
                  type="number"
                  className="input mono num"
                  data-testid={`md-${prefix}-op-seq-${idx}`}
                  value={op.op_seq}
                  onChange={(e) =>
                    setOps((prev) => prev.map((o, i) => (i === idx ? { ...o, op_seq: e.target.value } : o)))
                  }
                />
              </div>
              <div className="field">
                <label>Operation Name</label>
                <input
                  className="input"
                  data-testid={`md-${prefix}-op-name-${idx}`}
                  placeholder="e.g. CNC Mill Op 10"
                  value={op.name}
                  onChange={(e) =>
                    setOps((prev) => prev.map((o, i) => (i === idx ? { ...o, name: e.target.value } : o)))
                  }
                />
              </div>
              <div className="field">
                <label>Work Center</label>
                <input
                  className="input mono"
                  list="md-work-center-options"
                  data-testid={`md-${prefix}-op-wc-${idx}`}
                  placeholder="WC-HAAS-VF4"
                  value={op.work_center_id}
                  onChange={(e) =>
                    setOps((prev) =>
                      prev.map((o, i) => (i === idx ? { ...o, work_center_id: e.target.value } : o)),
                    )
                  }
                />
              </div>
              <div className="field">
                <label>Setup (min)</label>
                <input
                  className="input mono num"
                  value={op.setup_minutes}
                  onChange={(e) =>
                    setOps((prev) =>
                      prev.map((o, i) => (i === idx ? { ...o, setup_minutes: e.target.value } : o)),
                    )
                  }
                />
              </div>
              <div className="field">
                <label>Run/Unit (min)</label>
                <input
                  className="input mono num"
                  value={op.run_minutes_per_unit}
                  onChange={(e) =>
                    setOps((prev) =>
                      prev.map((o, i) => (i === idx ? { ...o, run_minutes_per_unit: e.target.value } : o)),
                    )
                  }
                />
              </div>
              <label
                style={{
                  display: "inline-flex",
                  alignItems: "center",
                  gap: 5,
                  height: 32,
                  fontSize: "var(--text-xs)",
                  color: "var(--text-secondary)",
                  cursor: "pointer",
                  whiteSpace: "nowrap",
                }}
              >
                <input
                  type="checkbox"
                  data-testid={`md-${prefix}-op-outside-${idx}`}
                  checked={op.is_outside_process}
                  onChange={(e) =>
                    setOps((prev) =>
                      prev.map((o, i) => (i === idx ? { ...o, is_outside_process: e.target.checked } : o)),
                    )
                  }
                />
                <span>Outside Proc</span>
              </label>
              <button
                type="button"
                className="btn btn-icon btn-ghost"
                title="Remove operation"
                aria-label={`Remove operation ${idx + 1}`}
                onClick={() =>
                  setOps((prev) => (prev.length <= 1 ? [createEmptyRoutingOp(10)] : prev.filter((_, i) => i !== idx)))
                }
              >
                <Trash2 size={13} />
              </button>
            </div>
            {op.is_outside_process && (
              <div style={{ display: "flex", gap: 8, alignItems: "flex-end" }}>
                <div className="field" style={{ width: 220 }}>
                  <label>Subcontract Vendor (Outside Process)</label>
                  <input
                    className="input mono"
                    list="md-vendor-options"
                    placeholder="Vendor ID (e.g. VEND-ANODIZE)"
                    value={op.subcontract_vendor_id}
                    onChange={(e) =>
                      setOps((prev) =>
                        prev.map((o, i) => (i === idx ? { ...o, subcontract_vendor_id: e.target.value } : o)),
                      )
                    }
                  />
                </div>
              </div>
            )}
          </div>
        ))}
      </div>
    </div>
  );

  const renderCustomerExtraEditor = (
    draft: CustomerExtraDraft,
    setDraft: React.Dispatch<React.SetStateAction<CustomerExtraDraft>>,
    prefix: "create" | "edit",
  ) => (
    <div
      data-testid={`md-${prefix}-customer-details`}
      style={{
        display: "flex",
        flexDirection: "column",
        gap: 12,
        width: "100%",
        paddingTop: 10,
        borderTop: "1px solid var(--border-hairline)",
      }}
    >
      {/* Billing & Shipping Addresses */}
      <div style={{ display: "grid", gridTemplateColumns: "repeat(auto-fit, minmax(260px, 1fr))", gap: 12 }}>
        <div
          style={{
            display: "flex",
            flexDirection: "column",
            gap: 6,
            padding: 10,
            borderRadius: "var(--radius-sm)",
            border: "1px solid var(--border-hairline)",
            background: "var(--bg-subtle)",
          }}
        >
          <span style={{ fontSize: "var(--text-xs)", fontWeight: 650, color: "var(--text-secondary)" }}>
            Billing Address
          </span>
          <input
            className="input"
            data-testid={`md-${prefix}-billing-street`}
            placeholder="Street address"
            value={draft.billing_address.street}
            onChange={(e) =>
              setDraft((prev) => ({
                ...prev,
                billing_address: { ...prev.billing_address, street: e.target.value },
              }))
            }
          />
          <input
            className="input"
            placeholder="Suite / Unit (optional)"
            value={draft.billing_address.street2}
            onChange={(e) =>
              setDraft((prev) => ({
                ...prev,
                billing_address: { ...prev.billing_address, street2: e.target.value },
              }))
            }
          />
          <div style={{ display: "grid", gridTemplateColumns: "1.4fr 0.65fr 0.85fr 0.55fr", gap: 6 }}>
            <input
              className="input"
              data-testid={`md-${prefix}-billing-city`}
              placeholder="City"
              value={draft.billing_address.city}
              onChange={(e) =>
                setDraft((prev) => ({
                  ...prev,
                  billing_address: { ...prev.billing_address, city: e.target.value },
                }))
              }
            />
            <input
              className="input"
              data-testid={`md-${prefix}-billing-state`}
              placeholder="State"
              value={draft.billing_address.state}
              onChange={(e) =>
                setDraft((prev) => ({
                  ...prev,
                  billing_address: { ...prev.billing_address, state: e.target.value },
                }))
              }
            />
            <input
              className="input mono"
              data-testid={`md-${prefix}-billing-zip`}
              placeholder="ZIP"
              value={draft.billing_address.postal_code}
              onChange={(e) =>
                setDraft((prev) => ({
                  ...prev,
                  billing_address: { ...prev.billing_address, postal_code: e.target.value },
                }))
              }
            />
            <input
              className="input mono"
              placeholder="US"
              value={draft.billing_address.country_iso2}
              onChange={(e) =>
                setDraft((prev) => ({
                  ...prev,
                  billing_address: { ...prev.billing_address, country_iso2: e.target.value },
                }))
              }
            />
          </div>
        </div>

        <div
          style={{
            display: "flex",
            flexDirection: "column",
            gap: 6,
            padding: 10,
            borderRadius: "var(--radius-sm)",
            border: "1px solid var(--border-hairline)",
            background: "var(--bg-subtle)",
          }}
        >
          <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
            <span style={{ fontSize: "var(--text-xs)", fontWeight: 650, color: "var(--text-secondary)" }}>
              Shipping Address
            </span>
            <button
              type="button"
              className="btn btn-ghost"
              data-testid={`md-${prefix}-copy-billing-btn`}
              style={{ fontSize: 11, padding: "2px 6px", height: 22 }}
              onClick={() =>
                setDraft((prev) => ({
                  ...prev,
                  shipping_address: { ...prev.billing_address },
                }))
              }
            >
              <Copy size={11} />
              <span>Copy Billing</span>
            </button>
          </div>
          <input
            className="input"
            data-testid={`md-${prefix}-shipping-street`}
            placeholder="Street address"
            value={draft.shipping_address.street}
            onChange={(e) =>
              setDraft((prev) => ({
                ...prev,
                shipping_address: { ...prev.shipping_address, street: e.target.value },
              }))
            }
          />
          <input
            className="input"
            placeholder="Dock / Receiving note (optional)"
            value={draft.shipping_address.street2}
            onChange={(e) =>
              setDraft((prev) => ({
                ...prev,
                shipping_address: { ...prev.shipping_address, street2: e.target.value },
              }))
            }
          />
          <div style={{ display: "grid", gridTemplateColumns: "1.4fr 0.65fr 0.85fr 0.55fr", gap: 6 }}>
            <input
              className="input"
              data-testid={`md-${prefix}-shipping-city`}
              placeholder="City"
              value={draft.shipping_address.city}
              onChange={(e) =>
                setDraft((prev) => ({
                  ...prev,
                  shipping_address: { ...prev.shipping_address, city: e.target.value },
                }))
              }
            />
            <input
              className="input"
              data-testid={`md-${prefix}-shipping-state`}
              placeholder="State"
              value={draft.shipping_address.state}
              onChange={(e) =>
                setDraft((prev) => ({
                  ...prev,
                  shipping_address: { ...prev.shipping_address, state: e.target.value },
                }))
              }
            />
            <input
              className="input mono"
              data-testid={`md-${prefix}-shipping-zip`}
              placeholder="ZIP"
              value={draft.shipping_address.postal_code}
              onChange={(e) =>
                setDraft((prev) => ({
                  ...prev,
                  shipping_address: { ...prev.shipping_address, postal_code: e.target.value },
                }))
              }
            />
            <input
              className="input mono"
              placeholder="US"
              value={draft.shipping_address.country_iso2}
              onChange={(e) =>
                setDraft((prev) => ({
                  ...prev,
                  shipping_address: { ...prev.shipping_address, country_iso2: e.target.value },
                }))
              }
            />
          </div>
        </div>
      </div>

      {/* Customer Contacts */}
      <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
        <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
          <span style={{ fontSize: "var(--text-xs)", fontWeight: 650, color: "var(--text-secondary)" }}>
            Customer Contacts ({draft.contacts.length})
          </span>
          <button
            type="button"
            className="btn"
            data-testid={`md-${prefix}-add-contact-btn`}
            onClick={() =>
              setDraft((prev) => ({
                ...prev,
                contacts: [...prev.contacts, createEmptyContact(prev.contacts.length)],
              }))
            }
          >
            <UserPlus size={12} />
            <span>Add Contact</span>
          </button>
        </div>
        {draft.contacts.length === 0 ? (
          <div style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
            No additional contacts added yet. Click &ldquo;Add Contact&rdquo; for buyers, AP, or receiving contacts.
          </div>
        ) : (
          <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
            {draft.contacts.map((contact, idx) => (
              <div
                key={`${prefix}-contact-${idx}`}
                style={{
                  display: "grid",
                  gridTemplateColumns: "1.2fr 1fr 1.3fr 0.95fr auto auto",
                  gap: 6,
                  alignItems: "end",
                }}
              >
                <div className="field">
                  <label>Name</label>
                  <input
                    className="input"
                    data-testid={`md-${prefix}-contact-name-${idx}`}
                    placeholder="Full name"
                    value={contact.name}
                    onChange={(e) =>
                      setDraft((prev) => ({
                        ...prev,
                        contacts: prev.contacts.map((c, i) => (i === idx ? { ...c, name: e.target.value } : c)),
                      }))
                    }
                  />
                </div>
                <div className="field">
                  <label>Role</label>
                  <input
                    className="input"
                    placeholder="Buyer / AP / Receiving"
                    value={contact.role}
                    onChange={(e) =>
                      setDraft((prev) => ({
                        ...prev,
                        contacts: prev.contacts.map((c, i) => (i === idx ? { ...c, role: e.target.value } : c)),
                      }))
                    }
                  />
                </div>
                <div className="field">
                  <label>Email</label>
                  <input
                    className="input"
                    placeholder="contact@company.com"
                    value={contact.email}
                    onChange={(e) =>
                      setDraft((prev) => ({
                        ...prev,
                        contacts: prev.contacts.map((c, i) => (i === idx ? { ...c, email: e.target.value } : c)),
                      }))
                    }
                  />
                </div>
                <div className="field">
                  <label>Phone</label>
                  <input
                    className="input"
                    placeholder="555-0100"
                    value={contact.phone}
                    onChange={(e) =>
                      setDraft((prev) => ({
                        ...prev,
                        contacts: prev.contacts.map((c, i) => (i === idx ? { ...c, phone: e.target.value } : c)),
                      }))
                    }
                  />
                </div>
                <label
                  style={{
                    display: "inline-flex",
                    alignItems: "center",
                    gap: 4,
                    height: 32,
                    fontSize: "var(--text-xs)",
                    color: "var(--text-secondary)",
                    cursor: "pointer",
                  }}
                >
                  <input
                    type="checkbox"
                    checked={contact.is_primary}
                    onChange={(e) =>
                      setDraft((prev) => ({
                        ...prev,
                        contacts: prev.contacts.map((c, i) =>
                          i === idx ? { ...c, is_primary: e.target.checked } : c,
                        ),
                      }))
                    }
                  />
                  <span>Primary</span>
                </label>
                <button
                  type="button"
                  className="btn btn-icon btn-ghost"
                  title="Remove contact"
                  aria-label={`Remove contact ${idx + 1}`}
                  onClick={() =>
                    setDraft((prev) => ({
                      ...prev,
                      contacts: prev.contacts.filter((_, i) => i !== idx),
                    }))
                  }
                >
                  <Trash2 size={13} />
                </button>
              </div>
            ))}
          </div>
        )}
      </div>
    </div>
  );

  const editDrawerWidth =
    isBomKind || isRoutingKind || isCustomerKind || isOrderKind ? "lg" : "md";

  return (
    <>
      {/* Shared Autocomplete Datalists */}
      <datalist id="md-catalog-item-options">
        {catalogItems.map((it) => (
          <option key={it.id} value={it.id}>
            {it.name}
          </option>
        ))}
      </datalist>
      <datalist id="md-work-center-options">
        {workCentersList.map((wc) => (
          <option key={wc.id} value={wc.id}>
            {wc.name}
          </option>
        ))}
      </datalist>
      <datalist id="md-vendor-options">
        {vendorsList.map((v) => (
          <option key={v.id} value={v.id}>
            {v.name}
          </option>
        ))}
      </datalist>
      <datalist id="md-price-list-options">
        {priceLists.map((pl) => (
          <option key={pl.id} value={pl.id}>
            {pl.name} ({pl.currency})
          </option>
        ))}
      </datalist>
      <datalist id="md-customer-tier-options">
        {CUSTOMER_TIER_OPTIONS.map((opt) => (
          <option key={opt.value} value={opt.value}>
            {opt.label}
          </option>
        ))}
      </datalist>
      <datalist id="md-delivery-block-options">
        <option value="01">01 — Credit Review</option>
        <option value="02">02 — Engineering / Quality Hold</option>
        <option value="03">03 — Customer Requested Hold</option>
      </datalist>
      <datalist id="md-billing-block-options">
        <option value="01">01 — Price Check</option>
        <option value="02">02 — Dispute / Manual Review</option>
        <option value="03">03 — Missing PO / Tax Cert</option>
      </datalist>

      <div className="page-header">
        <h1 className="page-title">Master Data</h1>
        <div className="page-actions" style={{ flexWrap: "wrap" }}>
          {isAgFarmFocused && (
            <button
              type="button"
              className="btn"
              data-testid="md-show-all-entities-btn"
              onClick={() => setShowAllWorkspaces(true)}
            >
              Show All Workspaces
            </button>
          )}
          {canCreateCurrentTab && isItemsKind && (
            <button
              type="button"
              className="btn btn-primary"
              data-testid="md-new-item-mm02-btn"
              onClick={() => setMm02Modal({ open: true, mode: "create", row: null })}
            >
              <Plus size={14} />
              <span>New Material</span>
            </button>
          )}
          {!isAccountsTab && kind === "work-orders" && (
            <button
              type="button"
              className="btn"
              data-testid="md-open-work-orders-btn"
              onClick={() => openWorkOrderInShopFloor()}
            >
              Manage in Work Orders →
            </button>
          )}
          {canCreateCurrentTab && !isItemsKind && (
            <button
              type="button"
              className="btn btn-primary"
              data-testid="md-new-record-btn"
              onClick={() => setCreateDrawerOpen(true)}
            >
              <Plus size={14} />
              <span>
                {kind === "purchase-orders" && !canIssuePurchaseOrder
                  ? "New Draft PO"
                  : `New ${currentTabMeta.label}`}
              </span>
            </button>
          )}
        </div>
      </div>

      {/* Entity subtabs separated between master data and transactional records */}
      {isAgFarmFocused ? (
        <div className="subtabs" role="tablist" aria-label="Master data entities" data-testid="md-tab-bar" style={{ flexWrap: "wrap" }}>
          {visibleTabs.map((item) => {
            const isActive = activeTab === item.slug;
            const count =
              item.slug === "accounts"
                ? isActive
                  ? accountRows.length
                  : isLiveServerConnected
                    ? null
                    : previewAccounts.length
                : isLiveServerConnected && isActive
                  ? rows.length
                  : isLiveServerConnected
                    ? null
                    : (previewRowsByKind[item.slug as MasterEntitySlug] ?? []).length;
            return (
              <button
                key={item.slug}
                type="button"
                role="tab"
                aria-selected={isActive}
                data-testid={`md-tab-${item.slug}`}
                className={`subtab${isActive ? " active" : ""}`}
                onClick={() => {
                  setActiveTab(item.slug);
                  setSelectedId(null);
                  setEditingRow(null);
                  setEditingAccount(null);
                  setCreateDrawerOpen(false);
                }}
              >
                <span>{item.label}</span>
                {count !== null && <span className="subtab-count">{count}</span>}
              </button>
            );
          })}
        </div>
      ) : (
        <div className="subtab-groups" data-testid="md-tab-bar">
          {(
            [
              {
                id: "master",
                label: "Master Data",
                tabs: visibleTabs.filter((t) => MASTER_DATA_SLUGS.has(t.slug)),
              },
              {
                id: "transactions",
                label: "Transactions",
                tabs: visibleTabs.filter((t) => TRANSACTIONAL_DOC_SLUGS.has(t.slug)),
              },
            ] as const
          ).map((group) => (
            <div key={group.id} className="subtab-group-row" data-testid={`md-tab-group-${group.id}`}>
              <span className="subtab-group-label">{group.label}</span>
              <div className="subtabs" role="tablist" aria-label={group.label} style={{ flexWrap: "wrap" }}>
                {group.tabs.map((item) => {
                  const isActive = activeTab === item.slug;
                  const count =
                    isLiveServerConnected && isActive
                      ? rows.length
                      : isLiveServerConnected
                        ? null
                        : (previewRowsByKind[item.slug as MasterEntitySlug] ?? []).length;
                  return (
                    <button
                      key={item.slug}
                      type="button"
                      role="tab"
                      aria-selected={isActive}
                      data-testid={`md-tab-${item.slug}`}
                      className={`subtab${isActive ? " active" : ""}`}
                      onClick={() => {
                        setActiveTab(item.slug);
                        setSelectedId(null);
                        setEditingRow(null);
                        setEditingAccount(null);
                        setCreateDrawerOpen(false);
                      }}
                    >
                      <span>{item.label}</span>
                      {count !== null && <span className="subtab-count">{count}</span>}
                    </button>
                  );
                })}
              </div>
            </div>
          ))}
        </div>
      )}

      {/* Modal: Create Record (for non-Item entities, keeping the catalog table clean above the fold) */}
      <DrawerModal
        open={createDrawerOpen && !isItemsKind}
        onClose={() => setCreateDrawerOpen(false)}
        title={`New ${currentTabMeta.label}`}
        subtitle={`Company ${activeCompany}`}
        variant="drawer"
        width={isOrderKind || isBomKind || isRoutingKind || isCustomerKind ? "xl" : "md"}
        testId="md-create-modal"
        footer={
          <div style={{ display: "flex", gap: 8, justifyContent: "flex-end" }}>
            <button type="button" className="btn" onClick={() => setCreateDrawerOpen(false)}>
              Cancel
            </button>
            <button
              type="submit"
              form={isAccountsTab ? "md-accounts-create-form" : "md-create-form"}
              className="btn btn-primary"
              data-testid={isAccountsTab ? "md-accounts-add-btn" : "md-create-submit-btn"}
            >
              <Plus size={14} />
              <span>{isAccountsTab ? "Save Account" : `Create ${currentTabMeta.label}`}</span>
            </button>
          </div>
        }
      >
        {isAccountsTab ? (
          <form
            id="md-accounts-create-form"
            onSubmit={async (e) => {
              await handleCreateAccount(e);
              setCreateDrawerOpen(false);
            }}
            data-testid="md-accounts-create-form"
            className="form-grid"
          >
            <div className="field">
              <label htmlFor="md-acct-code">Account Code</label>
              <input
                id="md-acct-code"
                className="input mono"
                required
                placeholder="5120"
                value={newAcctCode}
                onChange={(e) => setNewAcctCode(e.target.value)}
              />
            </div>
            <div className="field">
              <label htmlFor="md-acct-name">Account Name</label>
              <input
                id="md-acct-name"
                className="input"
                required
                placeholder="Custom Harvesting & Hauling"
                value={newAcctName}
                onChange={(e) => setNewAcctName(e.target.value)}
              />
            </div>
            <div className="field">
              <label htmlFor="md-acct-type">Type</label>
              <select
                id="md-acct-type"
                className="select"
                value={newAcctType}
                onChange={(e) => setNewAcctType(e.target.value)}
              >
                {ACCOUNT_TYPE_OPTIONS.map((opt) => (
                  <option key={opt.value} value={opt.value}>
                    {opt.label}
                  </option>
                ))}
              </select>
            </div>
            <div className="field">
              <label htmlFor="md-acct-role">Role (Optional)</label>
              <input
                id="md-acct-role"
                className="input"
                placeholder="e.g. bank, fuel"
                value={newAcctRole}
                onChange={(e) => setNewAcctRole(e.target.value)}
              />
            </div>
            <div className="field" style={{ gridColumn: "1 / -1" }}>
              <label htmlFor="md-acct-tax">Tax Line Hint</label>
              <input
                id="md-acct-tax"
                className="input"
                placeholder="e.g. Schedule F Line 15"
                value={newAcctTaxHint}
                onChange={(e) => setNewAcctTaxHint(e.target.value)}
              />
            </div>
          </form>
        ) : (
          <form
            id="md-create-form"
            onSubmit={handleCreate}
            style={{ display: "flex", flexWrap: "wrap", gap: 10 }}
          >
            <div className="field" style={{ width: 170 }}>
              <label htmlFor="md-code">{currentSchema.codeLabel}</label>
              <input
                id="md-code"
                className="input mono"
                placeholder={currentSchema.codePlaceholder}
                value={newCode}
                onChange={(e) => setNewCode(e.target.value)}
              />
            </div>
            <div className="field" style={{ flex: 1, minWidth: 220 }}>
              <label htmlFor="md-name">{currentSchema.nameLabel}</label>
              <input
                id="md-name"
                className="input"
                required
                list={isBomKind || isRoutingKind ? "md-catalog-item-options" : undefined}
                placeholder={currentSchema.namePlaceholder}
                value={newName}
                onChange={(e) => setNewName(e.target.value)}
              />
            </div>
            {currentSchema.extraFields.map((field) =>
              renderSchemaField(field, extraValues, setExtraValues, "md-create"),
            )}
            {isCustomerKind && (
              <div style={{ width: "100%" }}>
                <button
                  type="button"
                  className="btn"
                  data-testid="md-create-toggle-customer-details"
                  onClick={() => setShowCreateCustomerDetails((v) => !v)}
                >
                  {showCreateCustomerDetails ? "Hide Addresses & Contacts" : "Add Addresses & Contacts"}
                </button>
              </div>
            )}
            {isOrderKind &&
              renderOrderLinesEditor(
                kind as "sales-orders" | "purchase-orders",
                createOrderLines,
                setCreateOrderLines,
                "create",
              )}
            {isBomKind && renderBomLinesEditor(createBomLines, setCreateBomLines, "create")}
            {isRoutingKind && renderRoutingOpsEditor(createRoutingOps, setCreateRoutingOps, "create")}
            {isCustomerKind &&
              showCreateCustomerDetails &&
              renderCustomerExtraEditor(createCustomerExtra, setCreateCustomerExtra, "create")}
          </form>
        )}
      </DrawerModal>

      {/* Full Tabbed Material Master (MM01 / MM02) Modal */}
      <MrpItemMasterModal
        open={mm02Modal.open}
        mode={mm02Modal.mode}
        existingRow={mm02Modal.row}
        activeCompany={activeCompany}
        defaultPlant={defaultPlant}
        plantsList={plantsList}
        vendorsList={vendorsList}
        catalogItems={catalogItems}
        onClose={() => setMm02Modal({ open: false, mode: "create", row: null })}
        onSubmitPayload={handleSubmitMm02}
        pushToast={pushToast}
      />

      {/* Account Edit Drawer */}
      <DrawerModal
        open={Boolean(editingAccount)}
        onClose={() => setEditingAccount(null)}
        title={editingAccount ? `Edit Account · ${editingAccount.code}` : "Edit Account"}
        subtitle={editingAccount ? `Company ${activeCompany} · ${editingAccount.account_type}` : undefined}
        width="md"
        footer={
          <>
            <button type="button" className="btn" onClick={() => setEditingAccount(null)}>
              Cancel
            </button>
            <button type="submit" form="md-account-edit-form" className="btn btn-primary">
              Save Account
            </button>
          </>
        }
      >
        {editingAccount && (
          <form
            id="md-account-edit-form"
            onSubmit={handleSaveAccountEdit}
            style={{ display: "flex", flexDirection: "column", gap: 12 }}
          >
            <div className="field">
              <label htmlFor="md-edit-acct-name">Account Name</label>
              <input
                id="md-edit-acct-name"
                className="input"
                required
                value={editAcctName}
                onChange={(e) => setEditAcctName(e.target.value)}
              />
            </div>
            <div className="field">
              <label htmlFor="md-edit-acct-role">Account Role</label>
              <input
                id="md-edit-acct-role"
                className="input"
                placeholder="bank, ar, ap, cogs, fuel..."
                value={editAcctRole}
                onChange={(e) => setEditAcctRole(e.target.value)}
              />
            </div>
            <div className="field">
              <label htmlFor="md-edit-acct-tax">Tax Line Hint</label>
              <input
                id="md-edit-acct-tax"
                className="input"
                placeholder="e.g. Schedule F Line 19"
                value={editAcctTaxHint}
                onChange={(e) => setEditAcctTaxHint(e.target.value)}
              />
            </div>
            <label style={{ display: "inline-flex", alignItems: "center", gap: 8, cursor: "pointer" }}>
              <input
                type="checkbox"
                checked={editAcctActive}
                onChange={(e) => setEditAcctActive(e.target.checked)}
              />
              <span>Account is active</span>
            </label>
          </form>
        )}
      </DrawerModal>

      {/* CAS PUT Edit Drawer (Customers, BOMs CS02, Routings CA02, Orders, & All Other Entities) */}
      <DrawerModal
        open={Boolean(editingRow)}
        onClose={() => setEditingRow(null)}
        title={editingRow ? `Edit ${currentTabMeta.label} · ${editingRow.id}` : "Edit Record"}
        subtitle={
          editingRow
            ? `Record lock #${editingRow.version} · Company ${activeCompany}`
            : undefined
        }
        width={editDrawerWidth}
        footer={
          <>
            <button type="button" className="btn" onClick={() => setEditingRow(null)}>
              Cancel
            </button>
            <button type="submit" form="md-edit-form" className="btn btn-primary" data-testid="md-edit-save-btn">
              Save Changes
            </button>
          </>
        }
      >
        {editingRow && (
          <form id="md-edit-form" onSubmit={handleSaveEdit} style={{ display: "flex", flexDirection: "column", gap: 12 }}>
            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
              <span className="badge badge-neutral mono" title="Optimistic concurrency record lock">
                Lock #{editingRow.version}
              </span>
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
                    const merged = buildStructuredEditPayload(
                      base,
                      editName.trim() || editingRow.name,
                      editValues,
                    );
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
                    list={isBomKind || isRoutingKind ? "md-catalog-item-options" : undefined}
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
                {isBomKind && renderBomLinesEditor(editBomLines, setEditBomLines, "edit")}
                {isRoutingKind && renderRoutingOpsEditor(editRoutingOps, setEditRoutingOps, "edit")}
                {isCustomerKind &&
                  renderCustomerExtraEditor(editCustomerExtra, setEditCustomerExtra, "edit")}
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

      {/* Main Records Card */}
      {isAccountsTab ? (
        <div className="card" data-testid="md-accounts-table-card">
          <div className="card-header">
            <h2 className="card-title">
              <BookOpen size={14} />
              <span>Chart of Accounts</span>
            </h2>
            <span className="badge badge-neutral mono">{accountRows.length} accounts</span>
          </div>
          <DataTable
            data={accountRows}
            columns={accountColumns}
            getRowId={(r) => r.code}
            selectedId={selectedId}
            onSelectRow={(row) => {
              setSelectedId(row.code);
              inspect({
                id: row.code,
                kind: "Master · Account",
                area: "operations",
                title: `${row.code} · ${row.name}`,
                status: { label: row.is_active ? "active" : "inactive", tone: row.is_active ? "green" : "neutral" },
                deepLink: `bomcad://${activeTenant}/operations/master/accounts/${row.code}`,
                sections: [
                  {
                    title: "Account Details",
                    items: [
                      { label: "Account Code", value: row.code, mono: true },
                      { label: "Account Type", value: row.account_type },
                      { label: "Role", value: row.role || "—" },
                      { label: "Tax Line Hint", value: row.tax_line_hint || "—" },
                    ],
                  },
                ],
              });
            }}
            searchPlaceholder="Filter accounts by code, name, or tax line…"
          />
        </div>
      ) : (
        <div className="card">
          <div className="card-header">
            <h2 className="card-title">
              <Database size={14} />
              <span>{currentTabMeta.label}</span>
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
                kind: `Master · ${currentTabMeta.label}`,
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
                      { label: "Record lock", value: `#${row.version}`, mono: true },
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
            searchPlaceholder={`Filter ${currentTabMeta.label.toLowerCase()}…`}
          />
        </div>
      )}
    </>
  );
}
