import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { AlertTriangle, Box, CheckCircle2, Copy, Plus, Save, ShoppingCart, Tag, Trash2 } from "lucide-react";
import { bomcadApi } from "../../api/client";
import type { MultiPlantPartDto } from "./InventoryRemnantsView";
import { NewCustomer } from "./SalesQuoteRecords";
import { VALID_UNITS, normalizeOrderUnit, serviceVisitId } from "./SalesQuoteModel";
import { inBrowserSample } from "../../lib/browserSample";
import { DrawerModal } from "../../components/DrawerModal";
import { formatMoney, parseDecimal, todayIsoDate } from "../../lib/format";
import { useCapabilities } from "../../state/AppStateContext";
import type {
  CustomerRecord,
  ItemRecord,
  PlantMrpSettings,
  PlantRecord,
  PostalAddress,
  SalesOrderLineRecord,
  SalesOrderRecord,
  SalesOrderStatus,
  SalesPriceLookupResponse,
} from "../../types/domain";

export interface SalesOrderPartners {
  sold_to?: string;
  ship_to_name?: string;
  bill_to_name?: string;
  payer_name?: string;
  ship_to_customer_id?: string;
  bill_to_customer_id?: string;
  payer_customer_id?: string;
}

export interface ExtendedSalesOrderLineRecord extends SalesOrderLineRecord {
  configuration_json?: Record<string, unknown> | null;
  configured_sku?: string | null;
  configured_file_id?: string | null;
  is_configured_mto?: boolean;
  configured_bom_json?: Record<string, unknown> | null;
  configured_routing_json?: Record<string, unknown> | null;
}

export interface ExtendedSalesOrderRecord extends Omit<SalesOrderRecord, "lines"> {
  lines: ExtendedSalesOrderLineRecord[];
  partners?: SalesOrderPartners | null;
}

export interface ExtendedCustomerRecord extends CustomerRecord {
  credit_hold?: boolean;
  delivery_block?: string | null;
  billing_block?: string | null;
}

export interface ExtendedPlantMrpSettings extends PlantMrpSettings {
  material_status?: string | null;
}

export interface ExtendedItemRecord extends Omit<ItemRecord, "plant_mrp"> {
  material_status?: string | null;
  plant_mrp?: Record<string, ExtendedPlantMrpSettings>;
}

export interface SalesOrderPrefill {
  plantId?: string;
  customerId?: string;
  currency?: string;
  customerPo?: string;
  requestedDate?: string;
  lines: Array<{
    item_id: string;
    description: string;
    qty_ordered: string;
    unit?: string;
    unit_price: string;
    requested_date?: string;
    wbs_id?: string;
    configuration_json?: Record<string, unknown> | null;
    configured_sku?: string | null;
    configured_file_id?: string | null;
    is_configured_mto?: boolean;
    configured_bom_json?: Record<string, unknown> | null;
    configured_routing_json?: Record<string, unknown> | null;
  }>;
}

export interface SalesOrderModalProps {
  open: boolean;
  onClose: () => void;
  tenant: string;
  company: string;
  isLiveServerConnected: boolean;
  customers: Array<{ id: string; version: number; data: ExtendedCustomerRecord }>;
  items: Array<{ id: string; version: number; data: ItemRecord }>;
  plants: Array<{ id: string; version: number; data: PlantRecord }>;
  editingOrder?: { id: string; version: number; data: ExtendedSalesOrderRecord } | null;
  prefill?: SalesOrderPrefill | null;
  existingOrders: ReadonlyArray<{ id: string; data: ExtendedSalesOrderRecord }>;
  showHanaTabs?: boolean;
  onSaved: (order: ExtendedSalesOrderRecord, isEdit: boolean) => void;
  onError: (context: string, err: unknown) => void;
}

interface DraftLine {
  key: string;
  line_no: number;
  item_id: string;
  description: string;
  qty_ordered: string;
  qty_shipped: string;
  unit: string;
  unit_price: string;
  requested_date: string;
  wbs_id?: string;
  customMode: boolean;
  configuration_json?: Record<string, unknown> | null;
  configured_sku?: string | null;
  configured_file_id?: string | null;
  is_configured_mto?: boolean;
  configured_bom_json?: Record<string, unknown> | null;
  configured_routing_json?: Record<string, unknown> | null;
}

interface DraftAddress {
  street: string;
  street2: string;
  city: string;
  state: string;
  postal_code: string;
  country_iso2: string;
}

const CURRENCY_OPTIONS = ["USD", "EUR", "GBP", "CAD", "NOK", "JPY"] as const;

const DELIVERY_BLOCK_PRESETS = [
  "",
  "Engineering Sign-Off Required",
  "Awaiting Customer Approval",
  "Hold for Export Documentation",
  "Quality Inspection Hold",
] as const;

const BILLING_BLOCK_PRESETS = [
  "",
  "Pending Final Pricing Verification",
  "Awaiting Customer PO Amendment",
  "Pending Tax Exemption Certificate",
] as const;

function isEngineeringBlockText(text?: string | null): boolean {
  const trimmed = (text ?? "").trim();
  if (!trimmed) return false;
  return /(?:^|[\s_:-])(?:02(?:$|[\s_:-])|eng|eco|cad|design|drawing|spec|technical)/i.test(trimmed);
}

function addDaysIso(isoDate: string, days: number): string {
  const d = /^\d{4}-\d{2}-\d{2}$/.test(isoDate) ? new Date(`${isoDate}T00:00:00Z`) : new Date();
  d.setUTCDate(d.getUTCDate() + days);
  return d.toISOString().slice(0, 10);
}

export function isBlockingMaterialStatus(raw?: string | null): boolean {
  const norm = (raw ?? "").trim().toLowerCase();
  if (!norm) return false;
  if (
    [
      "01",
      "02",
      "04",
      "blocked",
      "hold",
      "blocked_for_sales",
      "blocked_all",
      "discontinued",
      "obsolete",
      "prototype",
      "z1",
      "z2",
      "z4",
    ].includes(norm)
  ) {
    return true;
  }
  return (
    norm.includes("block") ||
    norm.includes("hold") ||
    norm.includes("obsolete") ||
    norm.includes("discont")
  );
}

export function formatMaterialStatusLabel(
  raw?: string | null,
  discontinuedDate?: string,
): string | null {
  const trimmed = (raw ?? "").trim();
  const norm = trimmed.toLowerCase();
  if (!norm) return discontinuedDate ? "Discontinued" : null;
  switch (norm) {
    case "00":
    case "active":
    case "released":
      return "Active";
    case "01":
      return "Blocked for procurement";
    case "02":
      return "Blocked for BOM / routing";
    case "04":
    case "blocked_all":
      return "Blocked for all uses";
    case "blocked_for_sales":
      return "Blocked for sales";
    case "blocked":
      return "Blocked";
    case "hold":
      return "On hold";
    case "prototype":
      return "Prototype";
    case "obsolete":
      return "Obsolete";
    case "discontinued":
      return "Discontinued";
    default:
      if (/[a-z]/i.test(trimmed) && trimmed.length > 2) {
        return trimmed
          .replace(/[_-]+/g, " ")
          .replace(/\b\w/g, (ch) => ch.toUpperCase());
      }
      return `Status ${trimmed}`;
  }
}

export function resolveItemMmstaStatus(
  item: ExtendedItemRecord | null | undefined,
  plantId: string,
): { code: string | null; label: string | null; blocked: boolean; discontinuedDate?: string } {
  if (!item) return { code: null, label: null, blocked: false };
  const plantCfg = item.plant_mrp?.[plantId];
  const plantMmsta = plantCfg?.material_status?.trim() || null;
  const globalMmsta = item.material_status?.trim() || null;
  const code = plantMmsta || globalMmsta;
  const today = todayIsoDate();
  const discDate = plantCfg?.discontinuation_date;
  const isDiscontinued = Boolean(discDate && discDate <= today);
  const discontinuedDate = isDiscontinued ? discDate : undefined;
  return {
    code,
    label: formatMaterialStatusLabel(code, discontinuedDate),
    blocked: isBlockingMaterialStatus(code) || isDiscontinued,
    discontinuedDate,
  };
}

function toDraftAddress(addr?: PostalAddress | null): DraftAddress {
  return {
    street: addr?.street ?? "",
    street2: addr?.street2 ?? "",
    city: addr?.city ?? "",
    state: addr?.state ?? "",
    postal_code: addr?.postal_code ?? "",
    country_iso2: addr?.country_iso2 ?? "US",
  };
}

function toPostalAddressOrUndefined(draft: DraftAddress): PostalAddress | undefined {
  const street = draft.street.trim();
  const city = draft.city.trim();
  const state = draft.state.trim();
  const postal = draft.postal_code.trim();
  if (!street && !city && !state && !postal) {
    return undefined;
  }
  return {
    street,
    street2: draft.street2.trim() || undefined,
    city,
    state,
    postal_code: postal,
    country_iso2: draft.country_iso2.trim().toUpperCase() || "US",
  };
}

interface CustomerShipToLocationOption {
  id: string;
  label: string;
  recipient_name?: string | null;
  phone?: string | null;
  address: PostalAddress;
  delivery_instructions?: string | null;
  is_default?: boolean;
}

function makeBlankLine(lineNo: number, defaultRequestedDate = ""): DraftLine {
  return {
    key: `line-${lineNo}-${Math.random().toString(36).slice(2, 7)}`,
    line_no: lineNo,
    item_id: "",
    description: "",
    qty_ordered: "1",
    qty_shipped: "0",
    unit: "ea",
    unit_price: "",
    requested_date: defaultRequestedDate,
    customMode: false,
  };
}

export function SalesOrderModal({
  open,
  onClose,
  tenant,
  company,
  isLiveServerConnected,
  customers,
  items,
  plants,
  editingOrder,
  prefill,
  existingOrders,
  showHanaTabs = false,
  onSaved,
  onError,
}: SalesOrderModalProps) {
  const caps = useCapabilities();
  const isEdit = Boolean(editingOrder);

  const defaultPlantId = useMemo(() => {
    if (plants.length > 1) return "";
    return plants[0]?.data?.plant_id || plants[0]?.id || `${company}-01`;
  }, [plants, company]);

  const [orderId, setOrderId] = useState("");
  const [addCustomer, setAddCustomer] = useState(false);
  const [customerId, setCustomerId] = useState("");
  const [plantId, setPlantId] = useState(defaultPlantId);
  const [customerPo, setCustomerPo] = useState("");
  const samePo = customerId && customerPo.trim() && existingOrders.find(({ id, data }) =>
    id !== editingOrder?.id && data.customer_id === customerId &&
    data.customer_po?.trim().toLowerCase() === customerPo.trim().toLowerCase());
  const [orderDate, setOrderDate] = useState(todayIsoDate);
  const [requestedDate, setRequestedDate] = useState(() => addDaysIso(todayIsoDate(), 14));
  const [currency, setCurrency] = useState("USD");
  const [paymentTermsDays, setPaymentTermsDays] = useState("30");
  const [status, setStatus] = useState<SalesOrderStatus>("confirmed");

  const [soldToName, setSoldToName] = useState("");
  const [shipToName, setShipToName] = useState("");
  const [billToName, setBillToName] = useState("");
  const [payerName, setPayerName] = useState("");
  const [shipToCustomerId, setShipToCustomerId] = useState("");
  const [selectedShipToLocId, setSelectedShipToLocId] = useState("");
  const [billToCustomerId, setBillToCustomerId] = useState("");
  const [payerCustomerId, setPayerCustomerId] = useState("");

  const [billTo, setBillTo] = useState<DraftAddress>(() => toDraftAddress(null));
  const [shipTo, setShipTo] = useState<DraftAddress>(() => toDraftAddress(null));

  const [deliveryBlock, setDeliveryBlock] = useState("");
  const [billingBlock, setBillingBlock] = useState("");

  const [lines, setLines] = useState<DraftLine[]>([makeBlankLine(10)]);
  const hasBooking = lines.some(serviceVisitId);
  const fixedCustomer = hasBooking || lines.some((line) => line.is_configured_mto);
  const hasRoutedPrefill = Boolean(prefill?.plantId && lines.some((line) =>
    line.is_configured_mto && line.configured_routing_json?.plant === prefill.plantId));
  const [linePriceLookups, setLinePriceLookups] = useState<Record<string, SalesPriceLookupResponse>>({});
  const [saving, setSaving] = useState(false);
  const [validationError, setValidationError] = useState<string | null>(null);
  const initSessionRef = useRef<string | null>(null);
  const lookupSeqRef = useRef<Record<string, number>>({});

  const findCustomer = useCallback(
    (cid: string) =>
      customers.find(
        (c) => c.id === cid || c.data.id === cid || c.data.code === cid,
      )?.data ?? null,
    [customers],
  );

  const selectedCustomerObj = useMemo(
    () => findCustomer(customerId),
    [findCustomer, customerId],
  );

  const selectedPayerObj = useMemo(
    () => (payerCustomerId ? findCustomer(payerCustomerId) : selectedCustomerObj),
    [findCustomer, payerCustomerId, selectedCustomerObj],
  );

  const shipToLocationsQuery = useQuery({
    queryKey: ["crm-ship-to", tenant, customerId],
    queryFn: async () => {
      try {
        const res = (await bomcadApi.listCustomerShipTo(tenant, customerId)) as unknown as {
          locations?: CustomerShipToLocationOption[];
        };
        return Array.isArray(res?.locations) ? res.locations : [];
      } catch {
        return [] as CustomerShipToLocationOption[];
      }
    },
    enabled: open && isLiveServerConnected && Boolean(customerId.trim()),
    retry: false,
  });

  const customerShipToLocations = shipToLocationsQuery.data ?? [];

  const applyShipToLocation = (loc: CustomerShipToLocationOption) => {
    setSelectedShipToLocId(loc.id);
    setShipToCustomerId(customerId);
    setShipToName(loc.recipient_name?.trim() || loc.label || selectedCustomerObj?.name || "");
    setShipTo(toDraftAddress(loc.address));
  };

  const stock = useQuery({
    queryKey: ["ops-multi-plant-stock", tenant, company],
    queryFn: () => bomcadApi.getMultiPlantStock(tenant, { company }),
    enabled: open && !isEdit && isLiveServerConnected,
    retry: false,
  });
  const supply = Array.isArray(stock.data?.parts) ? stock.data.parts as MultiPlantPartDto[] : [];

  const itemByKey = useMemo(() => {
    const map = new Map<string, ExtendedItemRecord>();
    for (const it of items) {
      const ext = it.data as ExtendedItemRecord;
      map.set(it.id, ext);
      if (ext.id) map.set(ext.id, ext);
      if (ext.sku) map.set(ext.sku, ext);
    }
    return map;
  }, [items]);

  const lookupLinePrice = useCallback(
    async (
      lineKey: string,
      partCode: string,
      qtyStr: string,
      custId: string,
      proposedPriceStr?: string,
      autoApplyNetPrice = false,
    ) => {
      const seq = (lookupSeqRef.current[lineKey] ?? 0) + 1;
      lookupSeqRef.current[lineKey] = seq;
      setLinePriceLookups((current) => {
        if (!current[lineKey]) return current;
        const next = { ...current };
        delete next[lineKey];
        return next;
      });
      const cleanPart = partCode.trim();
      const qtyNum = parseDecimal(qtyStr);
      if (!isLiveServerConnected || !cleanPart || qtyNum <= 0) return;

      try {
        const res = await bomcadApi.lookupSalesPrice(tenant, {
          company,
          customer_id: custId.trim() || undefined,
          part_id: cleanPart,
          qty: qtyNum,
          proposed_unit_price:
            proposedPriceStr !== undefined && !autoApplyNetPrice && proposedPriceStr.trim() !== ""
              ? parseDecimal(proposedPriceStr).toFixed(2)
              : undefined,
        });
        if (lookupSeqRef.current[lineKey] !== seq) return;
        setLinePriceLookups((prev) => ({ ...prev, [lineKey]: res }));
        if (autoApplyNetPrice && parseDecimal(res.net_unit_price) > 0) {
          setLines((prev) =>
            prev.map((row) =>
              row.key === lineKey && parseDecimal(row.qty_shipped) <= 0
                ? { ...row, unit_price: parseDecimal(res.net_unit_price).toFixed(2) }
                : row,
            ),
          );
        }
      } catch {
        // Part may be custom/uncataloged — ignore price lookup failure gracefully.
      }
    },
    [company, isLiveServerConnected, tenant],
  );

  const applyCustomerDefaults = (cust: ExtendedCustomerRecord) => {
    setCustomerId(cust.id);
    setPaymentTermsDays(String(cust.payment_terms_days ?? 30));
    const billing = cust.billing_address ?? cust.shipping_address ?? null;
    const shipping = cust.shipping_address ?? cust.billing_address ?? null;
    setBillTo(toDraftAddress(billing));
    setShipTo(toDraftAddress(shipping));
    setSoldToName(cust.name);
    setShipToName(cust.name);
    setBillToName(cust.name);
    setPayerName(cust.name);
    setShipToCustomerId(cust.id);
    setSelectedShipToLocId("");
    setBillToCustomerId(cust.id);
    setPayerCustomerId(cust.id);
  };

  useEffect(() => {
    if (!open) {
      initSessionRef.current = null;
      return;
    }
    const sessionKey = editingOrder
      ? `edit:${editingOrder.id}:${editingOrder.version}`
      : prefill
        ? `prefill:${prefill.customerId ?? ""}:${prefill.lines.map((l) => l.item_id).join(",")}`
        : "create";
    if (initSessionRef.current === sessionKey) {
      return;
    }
    initSessionRef.current = sessionKey;
    setValidationError(null);
    setLinePriceLookups({});

    if (editingOrder) {
      const ord = editingOrder.data;
      const matchedCust = customers.find((c) => c.id === ord.customer_id)?.data;
      const fallbackName = matchedCust?.name ?? ord.customer_id;
      setOrderId(ord.id);
      setCustomerId(ord.customer_id);
      setPlantId(ord.plant_id || defaultPlantId);
      setCustomerPo(ord.customer_po ?? "");
      setOrderDate(ord.order_date || todayIsoDate());
      setRequestedDate(ord.requested_date || addDaysIso(ord.order_date || todayIsoDate(), 14));
      setCurrency(ord.currency || "USD");
      setPaymentTermsDays(String(ord.payment_terms_days ?? matchedCust?.payment_terms_days ?? 30));
      setStatus(ord.status ?? "confirmed");
      setSoldToName(ord.partners?.sold_to ?? fallbackName);
      setShipToName(ord.partners?.ship_to_name ?? fallbackName);
      setBillToName(ord.partners?.bill_to_name ?? fallbackName);
      setPayerName(ord.partners?.payer_name ?? fallbackName);
      setShipToCustomerId(ord.partners?.ship_to_customer_id ?? ord.customer_id);
      setSelectedShipToLocId("");
      setBillToCustomerId(ord.partners?.bill_to_customer_id ?? ord.customer_id);
      setPayerCustomerId(ord.partners?.payer_customer_id ?? ord.customer_id);
      setBillTo(toDraftAddress(ord.bill_to ?? matchedCust?.billing_address));
      setShipTo(toDraftAddress(ord.ship_to ?? matchedCust?.shipping_address));
      setDeliveryBlock(ord.delivery_block ?? "");
      setBillingBlock(ord.billing_block ?? "");
      const hydrated =
        (ord.lines ?? []).length > 0
          ? ord.lines.map((l, idx) => {
              const catalogMatch = items.some((it) => it.id === l.item_id || it.data.sku === l.item_id);
              return {
                key: `edit-${l.line_no}-${idx}`,
                line_no: l.line_no || (idx + 1) * 10,
                item_id: l.item_id,
                description: l.description,
                qty_ordered: String(l.qty_ordered ?? "1"),
                qty_shipped: String(l.qty_shipped ?? "0"),
                unit: normalizeOrderUnit(l.unit),
                unit_price: String(l.unit_price ?? "0.00"),
                requested_date: parseDecimal(l.qty_shipped ?? "0") > 0
                  ? l.requested_date || ord.requested_date || ""
                  : l.requested_date === ord.requested_date ? "" : l.requested_date ?? "",
                wbs_id: l.wbs_id ?? undefined,
                customMode: !catalogMatch,
                configuration_json: l.configuration_json ?? null,
                configured_sku: l.configured_sku ?? null,
                configured_file_id: l.configured_file_id ?? null,
                is_configured_mto: Boolean(l.is_configured_mto),
                configured_bom_json: l.configured_bom_json ?? null,
                configured_routing_json: l.configured_routing_json ?? null,
              };
            })
          : [makeBlankLine(10)];
      setLines(hydrated);
      if (isLiveServerConnected) {
        for (const row of hydrated) {
          if (row.item_id && !row.is_configured_mto && !serviceVisitId(row)) {
            void lookupLinePrice(row.key, row.item_id, row.qty_ordered, ord.customer_id, row.unit_price, false);
          }
        }
      }
      return;
    }

    // Creating a new Sales Order (optionally with prefill from 3D Configurator or Customer 360)
    const today = todayIsoDate();
    const year = today.slice(0, 4);
    let nextNum = 1001 + existingOrders.length;
    while (existingOrders.some((entry) => entry.id === `SO-${year}-${nextNum}`)) nextNum++;
    setOrderId(`SO-${year}-${nextNum}`);
    setPlantId(prefill?.plantId || defaultPlantId);
    setOrderDate(today);
    setRequestedDate(prefill?.requestedDate ?? addDaysIso(today, 14));
    setCustomerPo(prefill?.customerPo ?? "");
    setCurrency(prefill?.currency || "USD");
    setStatus("confirmed");
    setDeliveryBlock("");
    setBillingBlock("");

    const prefillCust = prefill?.customerId
      ? customers.find((c) => c.id === prefill.customerId)?.data
      : customers.length === 1 ? customers[0].data : undefined;

    if (prefillCust) {
      applyCustomerDefaults(prefillCust);
    } else {
      setCustomerId(prefill?.customerId ?? "");
      setPaymentTermsDays("30");
      setBillTo(toDraftAddress(null));
      setShipTo(toDraftAddress(null));
      setSoldToName("");
      setShipToName("");
      setBillToName("");
      setPayerName("");
      setShipToCustomerId("");
      setSelectedShipToLocId("");
      setBillToCustomerId("");
      setPayerCustomerId("");
    }

    if (prefill && prefill.lines.length > 0) {
      setLines(
        prefill.lines.map((l, idx) => ({
          key: `prefill-${idx}-${Date.now()}`,
          line_no: (idx + 1) * 10,
          item_id: l.item_id,
          description: l.description,
          qty_ordered: l.qty_ordered,
          qty_shipped: "0",
          unit: normalizeOrderUnit(l.unit),
          unit_price: l.unit_price,
          requested_date: l.requested_date === prefill.requestedDate ? "" : l.requested_date ?? "",
          wbs_id: l.wbs_id ?? undefined,
          customMode:
            Boolean(l.is_configured_mto) ||
            !items.some((it) => it.id === l.item_id || it.data.sku === l.item_id),
          configuration_json: l.configuration_json ?? null,
          configured_sku: l.configured_sku ?? null,
          configured_file_id: l.configured_file_id ?? null,
          is_configured_mto: Boolean(l.is_configured_mto),
          configured_bom_json: l.configured_bom_json ?? null,
          configured_routing_json: l.configured_routing_json ?? null,
        })),
      );
    } else {
      setLines([makeBlankLine(10)]);
    }
  }, [open, editingOrder, prefill, customers, items, defaultPlantId, existingOrders, isLiveServerConnected, lookupLinePrice]);

  const grandTotal = useMemo(
    () =>
      lines.reduce(
        (sum, l) => sum + Math.max(0, parseDecimal(l.qty_ordered)) * Math.max(0, parseDecimal(l.unit_price)),
        0,
      ),
    [lines],
  );

  // Sanity check: flag when Requested Ship Date precedes Order Date
  const shipDateBeforeOrderDate = Boolean(
    orderDate && requestedDate && requestedDate < orderDate,
  );

  // Detect any line with a blocking material status at the selected plant
  const blockedMaterialLines = useMemo(() => {
    const flagged: Array<{ lineNo: number; itemId: string; code: string; label: string }> = [];
    for (const l of lines) {
      if (!l.item_id.trim() || l.is_configured_mto) continue;
      const itemObj = itemByKey.get(l.item_id.trim());
      const st = resolveItemMmstaStatus(itemObj, plantId);
      if (st.blocked) {
        flagged.push({
          lineNo: l.line_no,
          itemId: l.item_id.trim(),
          code: st.code || (st.discontinuedDate ? `Discontinued ${st.discontinuedDate}` : "Blocked"),
          label:
            st.label ||
            (st.discontinuedDate ? `Discontinued ${st.discontinuedDate}` : st.code ? `Status ${st.code}` : "Blocked"),
        });
      }
    }
    return flagged;
  }, [lines, itemByKey, plantId]);

  const handleSelectCatalogItem = (lineKey: string, selectedVal: string) => {
    const targetLine = lines.find((l) => l.key === lineKey);
    if (targetLine && parseDecimal(targetLine.qty_shipped) > 0) {
      return;
    }
    const qtyForLookup = targetLine?.qty_ordered ?? "1";
    const found = items.find((it) => it.id === selectedVal || it.data.sku === selectedVal)?.data;
    const partId = found?.id || (selectedVal === "__custom__" ? "" : selectedVal);
    setLines((prev) => prev.map((line) => line.key !== lineKey ? line : {
      ...line,
      customMode: selectedVal === "__custom__",
      item_id: partId,
      description: found?.name || found?.description || found?.sku || partId,
      unit: normalizeOrderUnit(found?.base_unit),
      unit_price: parseDecimal(found?.default_sell_price) > 0
        ? parseDecimal(found?.default_sell_price).toFixed(2) : "",
    }));
    void lookupLinePrice(lineKey, partId, qtyForLookup, customerId, undefined, true);
  };

  const handleUpdateLine = (lineKey: string, patch: Partial<DraftLine>) => {
    const current = lines.find((l) => l.key === lineKey);
    const isShipped = Boolean(current && parseDecimal(current.qty_shipped) > 0);
    const safePatch: Partial<DraftLine> = isShipped
      ? (() => {
          const {
            item_id: _ignoredItem,
            customMode: _ignoredMode,
            unit: _ignoredUnit,
            unit_price: _ignoredPrice,
            ...rest
          } = patch;
          return rest;
        })()
      : patch;
    if (Object.keys(safePatch).length === 0) return;
    setLines((prev) => prev.map((l) => (l.key === lineKey ? { ...l, ...safePatch } : l)));

    if (!current || !isLiveServerConnected || current.is_configured_mto || serviceVisitId(current)) return;
    const nextItemId = (safePatch.item_id ?? current.item_id).trim();
    const nextQty = safePatch.qty_ordered ?? current.qty_ordered;
    const nextPrice = safePatch.unit_price ?? current.unit_price;

    if (safePatch.item_id !== undefined || safePatch.customMode !== undefined) {
      void lookupLinePrice(lineKey, "", nextQty, customerId);
    } else if (safePatch.qty_ordered !== undefined && nextItemId) {
      void lookupLinePrice(lineKey, nextItemId, nextQty, customerId, nextPrice, !isEdit);
    } else if (safePatch.unit_price !== undefined && nextItemId) {
      void lookupLinePrice(lineKey, nextItemId, nextQty, customerId, nextPrice, false);
    }
  };

  const handleAddLine = () => {
    const nextLineNo =
      lines.length > 0 ? Math.max(...lines.map((l) => l.line_no)) + 10 : 10;
    setLines((prev) => [...prev, makeBlankLine(nextLineNo)]);
  };

  const handleRemoveLine = (lineKey: string) => {
    setLines((prev) => {
      if (prev.length <= 1) return prev;
      const target = prev.find((l) => l.key === lineKey);
      if (target && parseDecimal(target.qty_shipped) > 0) return prev;
      return prev.filter((l) => l.key !== lineKey);
    });
  };

  const handleCustomerChanged = (val: string) => {
    if (val === "__custom__") {
      setCustomerId("");
      return;
    }
    const found = customers.find((c) => c.id === val)?.data;
    if (found) {
      applyCustomerDefaults(found);
      if (isLiveServerConnected) {
        for (const l of lines) {
          if (l.item_id.trim() && !l.is_configured_mto) {
            void lookupLinePrice(l.key, l.item_id, l.qty_ordered, found.id, l.unit_price, !isEdit);
          }
        }
      }
    }
  };

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    setValidationError(null);

    const trimmedId = orderId.trim();
    const trimmedCust = customerId.trim();
    const trimmedPlant = plantId.trim() || defaultPlantId;

    if (!trimmedId) {
      setValidationError("Please enter an order number.");
      return;
    }
    if (!isEdit && existingOrders.some((o) => o.id === trimmedId)) {
      setValidationError("That order number is already in use.");
      return;
    }
    if (!trimmedCust) {
      setValidationError("Please select or enter a customer.");
      return;
    }

    const validLines: ExtendedSalesOrderLineRecord[] = [];
    for (let i = 0; i < lines.length; i++) {
      const l = lines[i];
      const qtyNum = parseDecimal(l.qty_ordered);
      const shippedNum = Math.max(0, parseDecimal(l.qty_shipped));
      const priceNum = parseDecimal(l.unit_price);
      const desc = l.description.trim();
      const partCode = l.item_id.trim() || `CUSTOM-${(i + 1) * 10}`;
      if (!desc && !l.item_id.trim()) {
        setValidationError(`Line ${i + 1} needs a part or description.`);
        return;
      }
      if (qtyNum <= 0) {
        setValidationError(`Line ${i + 1} quantity must be greater than zero.`);
        return;
      }
      if (shippedNum > 0 && qtyNum < shippedNum) {
        setValidationError(
          `Line ${i + 1} quantity (${qtyNum}) cannot be less than already-shipped quantity (${shippedNum}).`,
        );
        return;
      }
      if (l.unit_price.trim() === "" || priceNum < 0) {
        setValidationError(`Line ${i + 1} needs a unit price. Enter 0 for a free item.`);
        return;
      }
      const item = itemByKey.get(partCode);
      const cost = item?.standard_unit_cost_6dp;
      const basis = !isEdit && !l.is_configured_mto && !!cost && item.base_unit === l.unit
        ? { estimated_unit_cost: cost } : undefined;
      const terms = l.configuration_json || basis;
      validLines.push({
        line_no: l.line_no || (i + 1) * 10,
        item_id: partCode,
        description: desc || partCode,
        qty_ordered: String(qtyNum),
        qty_shipped: l.qty_shipped || "0",
        unit: normalizeOrderUnit(l.unit),
        unit_price: l.is_configured_mto || serviceVisitId(l) ? l.unit_price : priceNum.toFixed(2),
        requested_date: l.requested_date.trim() || requestedDate || undefined,
        ...(l.wbs_id?.trim() ? { wbs_id: l.wbs_id.trim() } : {}),
        ...(terms ? { configuration_json: terms } : {}),
        ...(l.configured_sku ? { configured_sku: l.configured_sku } : {}),
        ...(l.configured_file_id ? { configured_file_id: l.configured_file_id } : {}),
        ...(l.is_configured_mto ? { is_configured_mto: true } : {}),
        ...(l.configured_bom_json ? { configured_bom_json: l.configured_bom_json } : {}),
        ...(l.configured_routing_json ? { configured_routing_json: l.configured_routing_json } : {}),
      });
    }

    const partners: SalesOrderPartners | undefined =
      soldToName.trim() ||
      shipToName.trim() ||
      billToName.trim() ||
      payerName.trim() ||
      shipToCustomerId.trim() ||
      billToCustomerId.trim() ||
      payerCustomerId.trim()
        ? {
            sold_to: soldToName.trim() || undefined,
            ship_to_name: shipToName.trim() || undefined,
            bill_to_name: billToName.trim() || undefined,
            payer_name: payerName.trim() || undefined,
            ship_to_customer_id: shipToCustomerId.trim() || undefined,
            bill_to_customer_id: billToCustomerId.trim() || undefined,
            payer_customer_id: payerCustomerId.trim() || undefined,
          }
        : undefined;

    const termsInt = Number(paymentTermsDays);
    const payload: ExtendedSalesOrderRecord = {
      id: trimmedId,
      company,
      plant_id: trimmedPlant,
      customer_id: trimmedCust,
      customer_po: customerPo.trim() || undefined,
      order_date: orderDate || todayIsoDate(),
      requested_date: requestedDate || undefined,
      currency: currency.trim().toUpperCase() || "USD",
      payment_terms_days: termsInt,
      bill_to: toPostalAddressOrUndefined(billTo),
      ship_to: toPostalAddressOrUndefined(shipTo),
      status,
      lines: validLines,
      delivery_block: caps.can_manage_credit_and_blocks
        ? deliveryBlock.trim() || null
        : editingOrder?.data.delivery_block ?? null,
      billing_block: caps.can_manage_credit_and_blocks
        ? billingBlock.trim() || null
        : editingOrder?.data.billing_block ?? null,
      credit_status: editingOrder?.data.credit_status ?? null,
      partners: partners ?? null,
      notes: editingOrder?.data.notes ?? [],
    };

    if (!isLiveServerConnected) {
      onSaved(payload, isEdit);
      onClose();
      return;
    }

    setSaving(true);
    try {
      if (editingOrder) {
        const res = await bomcadApi.updateMaster(
          tenant,
          "sales-orders",
          editingOrder.id,
          editingOrder.version,
          payload as unknown as Record<string, unknown>,
        );
        const savedData = (res?.data as unknown as ExtendedSalesOrderRecord) ?? payload;
        onSaved(savedData, true);
      } else {
        const res = await bomcadApi.createMaster(
          tenant,
          "sales-orders",
          payload as unknown as Record<string, unknown>,
        );
        const savedData = (res?.data as unknown as ExtendedSalesOrderRecord) ?? payload;
        onSaved(savedData, false);
      }
      onClose();
    } catch (err) {
      onError(isEdit ? `Save sales order ${trimmedId}` : "Create sales order", err);
    } finally {
      setSaving(false);
    }
  };

  return (
    <DrawerModal
      open={open}
      onClose={onClose}
      variant="modal"
      width="xl"
      testId="sales-order-modal"
      title={isEdit ? `Edit Sales Order ${editingOrder?.id}` : "New Sales Order"}
      footer={
        <div className="so-footer">
          <div style={{ fontSize: "var(--text-sm)", color: "var(--text-secondary)" }}>
            Order Total:{" "}
            <strong data-testid="so-modal-grand-total" className="mono money" style={{ color: "var(--text-primary)", fontSize: "var(--text-md)" }}>
              {formatMoney(grandTotal, currency)}
            </strong>{" "}
            <span style={{ color: "var(--text-muted)" }}>
              ({lines.length} {lines.length === 1 ? "line" : "lines"})
            </span>
          </div>
          <div style={{ display: "flex", gap: 8 }}>
            <button type="button" className="btn" onClick={onClose}>
              Cancel
            </button>
            <button
              type="submit"
              form="sales-order-modal-form"
              className="btn btn-primary"
              data-testid="so-modal-save-btn"
              disabled={saving || (!inBrowserSample && !caps.can_write_sales)}
              title={!inBrowserSample && !caps.can_write_sales ? "Read-only role cannot create or edit sales orders" : undefined}
            >
              <Save size={13} />
              <span>{saving ? "Saving…" : isEdit ? "Save Changes" : "Create Sales Order"}</span>
            </button>
          </div>
        </div>
      }
    >
      <form
        id="sales-order-modal-form"
        onSubmit={(e) => void handleSubmit(e)}
        style={{ display: "flex", flexDirection: "column", gap: "var(--gap-md)" }}
      >
        {validationError && (
          <div className="blocker-banner blocker-banner--error" role="alert">
            <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
              <AlertTriangle size={15} style={{ color: "var(--status-red)", flexShrink: 0 }} />
              <span className="blocker-banner-title">{validationError}</span>
            </div>
          </div>
        )}

        {/* Order Header Details */}
        <div className="form-grid">
          <div className="field">
            <label htmlFor="so-modal-id">Order Number</label>
            <input
              id="so-modal-id"
              data-testid="so-modal-id-input"
              className="input mono"
              value={orderId}
              readOnly={isEdit}
              onChange={(e) => setOrderId(e.target.value)}
              placeholder="SO-2026-1001"
              required
            />
          </div>

          <div className="field">
            <div className="so-customer">
              <label htmlFor="so-modal-customer">Customer</label>
              {!fixedCustomer && (inBrowserSample || (isLiveServerConnected && caps.can_write_sales)) &&
                <button type="button" className="btn-link" onClick={() => setAddCustomer(true)}>New customer</button>}
            </div>
            {customers.length > 0 ? (
              <select
                id="so-modal-customer"
                data-testid="so-modal-customer-select"
                disabled={fixedCustomer}
                className="select"
                required
                value={selectedCustomerObj?.id ?? (customerId ? "__custom__" : "")}
                onChange={(e) => handleCustomerChanged(e.target.value)}
              >
                <option value="" disabled>Select a customer…</option>
                {customers.map((c) => (
                  <option key={c.id} value={c.id}>
                    {c.data.name} ({c.data.code || c.id})
                    {c.data.customer_tier ? ` · ${c.data.customer_tier}` : ""}
                  </option>
                ))}
                {!selectedCustomerObj && customerId && (
                  <option value="__custom__">Other: {customerId}</option>
                )}
              </select>
            ) : (
              <input
                id="so-modal-customer"
                data-testid="so-modal-customer-input"
                disabled={fixedCustomer}
                className="input"
                value={customerId}
                onChange={(e) => setCustomerId(e.target.value)}
                placeholder="Enter customer ID (e.g. CUST-001)"
                required
              />
            )}
          </div>

          <div className="field">
            <label htmlFor="so-modal-plant">Fulfillment Plant</label>
            {plants.length > 0 ? (
              <select
                id="so-modal-plant"
                disabled={hasRoutedPrefill || hasBooking}
                required
                data-testid="so-modal-plant-select"
                className="select"
                value={plantId}
                onChange={(e) => setPlantId(e.target.value)}
              >
                <option disabled value="">Select a plant…</option>
                {plants.map((p) => {
                  const pid = p.data.plant_id || p.id;
                  return (
                    <option key={pid} value={pid}>
                      {p.data.name ? `${pid} · ${p.data.name}` : pid}
                    </option>
                  );
                })}
                {!plants.some((p) => (p.data.plant_id || p.id) === plantId) && plantId && (
                  <option value={plantId}>{plantId}</option>
                )}
              </select>
            ) : (
              <input
                id="so-modal-plant"
                disabled={hasRoutedPrefill || hasBooking}
                className="input mono"
                value={plantId}
                onChange={(e) => setPlantId(e.target.value)}
                required
              />
            )}
          </div>

          <div className="field">
            <label htmlFor="so-modal-po">Customer PO #</label>
            <input
              id="so-modal-po"
              data-testid="so-modal-po-input"
              className="input mono"
              value={customerPo}
              onChange={(e) => setCustomerPo(e.target.value)}
              placeholder="Optional customer PO"
            />
            {samePo && <small className="so-repeat" role="status">Also used on {samePo.id}</small>}
          </div>

          <div className="field">
            <label htmlFor="so-modal-order-date">Order Date</label>
            <input
              id="so-modal-order-date"
              type="date"
              className="input mono"
              value={orderDate}
              onChange={(e) => setOrderDate(e.target.value)}
            />
          </div>

          <div className="field">
            <label htmlFor="so-modal-req-date">Requested Ship Date</label>
            <input
              id="so-modal-req-date"
              data-testid="so-modal-req-date-input"
              type="date"
              className="input mono"
              value={requestedDate}
              onChange={(e) => setRequestedDate(e.target.value)}
            />
          </div>

          <div className="field">
            <label htmlFor="so-modal-currency">Currency</label>
            <select
              id="so-modal-currency"
              disabled={fixedCustomer}
              className="select mono"
              value={currency}
              onChange={(e) => setCurrency(e.target.value)}
            >
              {CURRENCY_OPTIONS.map((c) => (
                <option key={c} value={c}>
                  {c}
                </option>
              ))}
            </select>
          </div>

          <div className="field">
            <label htmlFor="so-modal-terms">Payment Terms (Days)</label>
            <input
              id="so-modal-terms"
              required
              type="number"
              min={0}
              max={365}
              className="input mono num"
              value={paymentTermsDays}
              onChange={(e) => setPaymentTermsDays(e.target.value)}
            />
          </div>
        </div>

        {/* Order Date vs Requested Ship Date sanity warning */}
        {shipDateBeforeOrderDate && (
          <div
            className="blocker-banner blocker-banner--warning"
            role="status"
            data-testid="so-modal-date-sanity-warning"
          >
            <div style={{ display: "flex", alignItems: "flex-start", gap: 8 }}>
              <AlertTriangle size={15} style={{ color: "var(--warn-ink)", marginTop: 2, flexShrink: 0 }} />
              <div>
                <div className="blocker-banner-title">
                  Requested ship date precedes order date
                </div>
                <div className="blocker-banner-detail">
                  Requested Ship Date (<span className="mono">{requestedDate}</span>) is earlier than
                  Order Date (<span className="mono">{orderDate}</span>). Verify the delivery schedule
                  with the customer before saving.
                </div>
              </div>
            </div>
          </div>
        )}

        {/* Account-level credit/block heads up when selecting a held Sold-To or Payer customer */}
        {((selectedCustomerObj &&
          (selectedCustomerObj.credit_hold ||
            selectedCustomerObj.delivery_block ||
            selectedCustomerObj.billing_block)) ||
          (selectedPayerObj &&
            selectedPayerObj.id !== selectedCustomerObj?.id &&
            (selectedPayerObj.credit_hold || selectedPayerObj.billing_block))) && (
          <div className="blocker-banner blocker-banner--warning">
            <div style={{ display: "flex", alignItems: "flex-start", gap: 8 }}>
              <AlertTriangle size={15} style={{ color: "var(--status-orange)", marginTop: 2, flexShrink: 0 }} />
              <div>
                <div className="blocker-banner-title">
                  Account hold notice ({selectedPayerObj?.name ?? selectedCustomerObj?.name})
                </div>
                <div className="blocker-banner-detail">
                  {[
                    selectedPayerObj?.credit_hold ? `Payer ${selectedPayerObj.name} is on credit hold` : "",
                    selectedCustomerObj?.delivery_block
                      ? `Delivery block: ${selectedCustomerObj.delivery_block}`
                      : "",
                    selectedPayerObj?.billing_block
                      ? `Billing block: ${selectedPayerObj.billing_block}`
                      : "",
                  ]
                    .filter(Boolean)
                    .join(" · ")}{" "}
                  — You can still save this order and request approval before shipping.
                </div>
              </div>
            </div>
          </div>
        )}

        {/* Material status warning banner */}
        {blockedMaterialLines.length > 0 && (
          <div className="blocker-banner blocker-banner--error" data-testid="so-modal-mmsta-warning">
            <div style={{ display: "flex", alignItems: "flex-start", gap: 8 }}>
              <AlertTriangle size={15} style={{ color: "var(--status-red)", marginTop: 2, flexShrink: 0 }} />
              <div>
                <div className="blocker-banner-title">
                  {showHanaTabs
                    ? `Plant Material Status (MARC.MMSTA) blocks sales release on ${blockedMaterialLines.length} line${blockedMaterialLines.length === 1 ? "" : "s"}`
                    : `Material status blocks sales release on ${blockedMaterialLines.length} line${blockedMaterialLines.length === 1 ? "" : "s"}`}
                </div>
                <div className="blocker-banner-detail">
                  {blockedMaterialLines
                    .map((b) =>
                      showHanaTabs
                        ? `Line ${b.lineNo} (${b.itemId}: status ${b.code})`
                        : `Line ${b.lineNo} (${b.itemId}: ${b.label})`,
                    )
                    .join(" · ")}{" "}
                  — Engineering clearance is required before shipment.
                </div>
              </div>
            </div>
          </div>
        )}

        {/* Dynamic Multi-Line Items Editor */}
        <div className="card">
          <div className="card-header">
            <h3 className="card-title" style={{ fontSize: "var(--text-sm)" }}>
              <ShoppingCart size={13} />
              <span>Line Items</span>
            </h3>
            <button
              type="button"
              className="btn"
              data-testid="so-add-line-btn"
              onClick={handleAddLine}
            >
              <Plus size={12} />
              <span>Add Line</span>
            </button>
          </div>
          <div className="so-entries">
            <table className="so-lines" aria-label="Order lines">
              <tbody>
                {lines.map((line, idx) => {
                  const ext = Math.max(0, parseDecimal(line.qty_ordered)) * Math.max(0, parseDecimal(line.unit_price));
                  const shippedQty = Math.max(0, parseDecimal(line.qty_shipped));
                  const hasShippedQty = shippedQty > 0;
                  const visit = serviceVisitId(line);
                  const fixed = line.is_configured_mto || visit;
                  const shippedLockTitle =
                    "Cannot change part after shipment — split remaining qty instead";
                  const shippedPriceUnitLockTitle =
                    "Shipped lines cannot change unit price or unit — split remaining qty instead";
                  const itemObj = line.item_id.trim() ? itemByKey.get(line.item_id.trim()) : undefined;
                  const shelf = !isEdit && !line.is_configured_mto && !stock.isError && !stock.isFetching && itemObj
                    && line.unit === itemObj.base_unit
                    ? supply.find((part) => part.part_id === line.item_id)?.by_plant.find((p) => p.plant_id === plantId)
                    : undefined;
                  const requested = shelf ? lines.reduce((sum, l) =>
                    sum + (l.item_id === line.item_id && l.unit === line.unit ? parseDecimal(l.qty_ordered) : 0), 0) : 0;
                  const available = Math.max(0, parseDecimal(shelf?.available) - parseDecimal(shelf?.open_demand_qty));
                  const left = Number((available - requested).toFixed(6));
                  const mmsta = resolveItemMmstaStatus(itemObj, plantId);
                  const lookup = linePriceLookups[line.key];
                  const enteredPriceNum = parseDecimal(line.unit_price);
                  const floorNum = lookup ? parseDecimal(lookup.floor_unit_price) : 0;
                  const breachesFloor =
                    Boolean(lookup) &&
                    (lookup.below_margin_floor ||
                      lookup.requires_pricing_approval ||
                      (floorNum > 0 && enteredPriceNum > 0 && enteredPriceNum < floorNum));

                  return (
                    <tr key={line.key} style={{ cursor: "default" }}>
                      <td className="so-number mono" data-label="Line">
                        {line.line_no}
                      </td>
                      <td className="so-item" data-label="Part">
                        {fixed ? (
                          <span className="mono" style={{ whiteSpace: "normal", overflowWrap: "anywhere" }}>
                            {line.configured_sku || line.item_id}
                          </span>
                        ) : items.length > 0 && !line.customMode ? (
                          <select
                            className="select"
                            aria-label={`Line ${idx + 1} part`}
                            data-testid={`so-line-item-select-${idx}`}
                            value={line.item_id}
                            disabled={hasShippedQty}
                            title={hasShippedQty ? shippedLockTitle : undefined}
                            onChange={(e) => handleSelectCatalogItem(line.key, e.target.value)}
                          >
                            <option value="">Pick a part…</option>
                            {items.map((it) => (
                              <option key={it.id} value={it.data.id || it.id}>
                                {it.data.sku || it.id} — {it.data.name}
                              </option>
                            ))}
                            <option value="__custom__">+ Type custom part…</option>
                          </select>
                        ) : (
                          <div style={{ display: "flex", gap: 4 }}>
                            <input
                              className="input mono"
                              aria-label={`Line ${idx + 1} part number`}
                              data-testid={`so-line-item-input-${idx}`}
                              value={line.item_id}
                              disabled={hasShippedQty}
                              title={hasShippedQty ? shippedLockTitle : undefined}
                              onChange={(e) => handleUpdateLine(line.key, { item_id: e.target.value })}
                              placeholder="Part / SKU"
                            />
                            {items.length > 0 && !hasShippedQty && (
                              <button
                                type="button"
                                className="btn btn-ghost"
                                title="Choose from catalog"
                                onClick={() => handleUpdateLine(line.key, { customMode: false })}
                                style={{ padding: "2px 6px", fontSize: "var(--text-xs)" }}
                              >
                                List
                              </button>
                            )}
                          </div>
                        )}

                        {/* Inline material status, shipped lock, and configured MTO badges */}
                        <div style={{ display: "flex", gap: 4, flexWrap: "wrap", marginTop: 4 }}>
                          {hasShippedQty && (
                            <span
                              className="badge badge-neutral mono"
                              data-testid={`so-line-shipped-badge-${idx}`}
                              title={shippedLockTitle}
                            >
                              {line.qty_shipped} shipped · Part locked
                            </span>
                          )}
                          {visit && <span className="cell-muted">Job {visit} · Agreed work</span>}
                          {line.is_configured_mto && (
                            <span className="badge badge-blue" data-testid={`so-line-mto-badge-${idx}`}>
                              <Box size={10} />
                              <span>Configured</span>
                            </span>
                          )}
                          {!line.is_configured_mto && mmsta.blocked && (
                            <span
                              className={`badge badge-red${showHanaTabs ? " mono" : ""}`}
                              data-testid={`so-line-mmsta-badge-${idx}`}
                            >
                              {showHanaTabs
                                ? `MMSTA ${mmsta.code || "DISC"} · Blocked (SO)`
                                : `${mmsta.label || (mmsta.code ? `Status ${mmsta.code}` : "Discontinued")} · Blocked`}
                            </span>
                          )}
                          {!line.is_configured_mto && !mmsta.blocked && mmsta.code && (
                            <span
                              className={`badge badge-green${showHanaTabs ? " mono" : ""}`}
                              data-testid={`so-line-mmsta-badge-${idx}`}
                            >
                              <CheckCircle2 size={10} />
                              <span>
                                {showHanaTabs
                                  ? `MMSTA ${mmsta.code}`
                                  : mmsta.label || `Status ${mmsta.code}`}
                              </span>
                            </span>
                          )}
                        </div>
                      </td>
                      <td className="so-desc" data-label="Description">
                        {fixed ? <span style={{ whiteSpace: "normal" }}>{line.description}</span> : (
                          <input
                            className="input"
                            aria-label={`Line ${idx + 1} description`}
                            data-testid={`so-line-desc-${idx}`}
                            value={line.description}
                            onChange={(e) => handleUpdateLine(line.key, { description: e.target.value })}
                            placeholder="Item or service description"
                          />
                        )}
                      </td>
                      <td className="so-qty align-right" data-label="Quantity">
                        {fixed ? line.qty_ordered : (
                          <input
                            type="number"
                            min={hasShippedQty ? shippedQty : 0.01}
                            step="any"
                            required
                            className="input mono num"
                            aria-label={`Line ${idx + 1} quantity`}
                            data-testid={`so-line-qty-${idx}`}
                            value={line.qty_ordered}
                            title={
                              hasShippedQty
                                ? `Minimum ${shippedQty} (already shipped)`
                                : undefined
                            }
                            onChange={(e) => handleUpdateLine(line.key, { qty_ordered: e.target.value })}
                          />
                        )}
                      </td>
                      <td className="so-unit" data-label="Unit">
                        {fixed ? line.unit : (
                          <select
                            className="select mono"
                            aria-label={`Line ${idx + 1} unit`}
                            data-testid={`so-line-unit-${idx}`}
                            value={line.unit}
                            disabled={hasShippedQty}
                            title={hasShippedQty ? shippedPriceUnitLockTitle : undefined}
                            onChange={(e) => handleUpdateLine(line.key, { unit: e.target.value })}
                          >
                            {VALID_UNITS.map((u) => (
                              <option key={u} value={u}>
                                {u.toUpperCase()}
                              </option>
                            ))}
                          </select>
                        )}
                      </td>
                      <td className="so-price align-right" data-label="Unit price">
                        {fixed ? formatMoney(line.unit_price, currency) : (
                          <input
                            type="number"
                            min={0}
                            step="0.01"
                            required
                            className="input mono num"
                            aria-label={`Line ${idx + 1} unit price`}
                            data-testid={`so-line-price-${idx}`}
                            value={line.unit_price}
                            disabled={hasShippedQty}
                            title={hasShippedQty ? shippedPriceUnitLockTitle : undefined}
                            onChange={(e) => handleUpdateLine(line.key, { unit_price: e.target.value })}
                          />
                        )}
                        {lookup && (
                          <div style={{ marginTop: 4, textAlign: "right" }}>
                            {breachesFloor ? (
                              <div
                                data-testid={`so-line-margin-alert-${idx}`}
                                style={{
                                  display: "inline-flex",
                                  flexDirection: "column",
                                  alignItems: "flex-end",
                                  gap: 2,
                                }}
                              >
                                <span className="badge badge-red mono">
                                  Below floor ({formatMoney(lookup.floor_unit_price, lookup.currency)})
                                </span>
                                {!hasShippedQty && (
                                  <button
                                    type="button"
                                    className="btn btn-ghost"
                                    style={{ fontSize: "11px", padding: "1px 4px" }}
                                    onClick={() =>
                                      handleUpdateLine(line.key, {
                                        unit_price: parseDecimal(lookup.net_unit_price).toFixed(2),
                                      })
                                    }
                                  >
                                    Use {formatMoney(lookup.net_unit_price, lookup.currency)}
                                  </button>
                                )}
                              </div>
                            ) : (
                              <span
                                className="mono"
                                data-testid={`so-line-price-hint-${idx}`}
                                style={{ fontSize: "11px", color: "var(--text-muted)" }}
                                title={
                                  lookup.applied_rules.length > 0
                                    ? `Applied: ${lookup.applied_rules
                                        .map((r) => (showHanaTabs ? r : r.replace(/^VK11:\s*/i, "")))
                                        .join(", ")}`
                                    : "Price list lookup"
                                }
                              >
                                <Tag size={10} style={{ verticalAlign: "-1px", marginRight: 2 }} />
                                {parseDecimal(lookup.applied_discount_pct) > 0
                                  ? `${lookup.applied_discount_pct}% off · `
                                  : ""}
                                {parseDecimal(lookup.margin_pct).toFixed(0)}% GM
                              </span>
                            )}
                          </div>
                        )}
                      </td>
                      <td className="so-date" data-label="Ship date">
                        <input
                          type="date"
                          className="input mono"
                          aria-label={`Line ${idx + 1} requested date`}
                          data-testid={`so-line-req-date-${idx}`}
                          value={line.requested_date || requestedDate}
                          disabled={parseDecimal(line.qty_shipped) >= parseDecimal(line.qty_ordered) && parseDecimal(line.qty_shipped) > 0}
                          onChange={(e) =>
                            handleUpdateLine(line.key, { requested_date: e.target.value === requestedDate ? "" : e.target.value })
                          }
                          title={
                            line.requested_date
                              ? `Per-line requested ship date (${line.requested_date})`
                              : `Uses order requested date (${requestedDate || "not set"})`
                          }
                        />
                        {line.requested_date && line.requested_date !== requestedDate && (
                          <small className="cell-muted">{parseDecimal(line.qty_shipped) > 0 ? "Original request" : "Separate date"}</small>
                        )}
                      </td>
                      <td className="so-amount align-right money" data-label="Line total">
                        {formatMoney(ext, currency)}
                      </td>
                      <td className="so-remove align-right" data-label="">
                        <button
                          type="button"
                          className="btn btn-icon btn-ghost"
                          disabled={lines.length <= 1 || hasShippedQty || !!visit}
                          onClick={() => handleRemoveLine(line.key)}
                          title={visit ? "Booked on job " + visit : hasShippedQty ? "Cannot remove line after shipment" : "Remove line"}
                          aria-label={`Remove line ${idx + 1}`}
                        >
                          <Trash2 size={13} />
                        </button>
                      </td>
                      {shelf && requested > 0 && (
                        <td className="so-shelf" data-testid={`so-stock-${idx}`}>
                          <span>{plantId} · {shelf.available} {line.unit} unreserved</span>
                          {parseDecimal(shelf.open_demand_qty) > 0 && <span>{shelf.open_demand_qty} already needed</span>}
                          <strong className={left < 0 ? "so-repeat" : undefined}>
                            {left < 0 ? `${-left} short on the shelf` : `${left} left after this order`}
                          </strong>
                        </td>
                      )}
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
        </div>

        <details className="so-addresses">
          <summary>Delivery and billing{shipToName && ` · Ship to ${shipToName}`}</summary>
          <div className="card">
          <div className="card-body form-grid">
            <div className="field">
              <label htmlFor="so-partner-sold">Sold-To Partner Name</label>
              <input
                id="so-partner-sold"
                className="input"
                value={soldToName}
                onChange={(e) => setSoldToName(e.target.value)}
                placeholder="Ordering customer"
              />
            </div>

            <div className="field">
              <label htmlFor="so-partner-ship-select">
                Ship-To Account / Location{showHanaTabs ? " (WE)" : ""}
              </label>
              {customers.length > 0 || customerShipToLocations.length > 0 ? (
                <select
                  id="so-partner-ship-select"
                  data-testid="so-partner-ship-select"
                  className="select"
                  value={selectedShipToLocId ? `loc:${selectedShipToLocId}` : shipToCustomerId}
                  onChange={(e) => {
                    const val = e.target.value;
                    if (val.startsWith("loc:")) {
                      const locId = val.slice(4);
                      const loc = customerShipToLocations.find((l) => l.id === locId);
                      if (loc) applyShipToLocation(loc);
                      return;
                    }
                    setSelectedShipToLocId("");
                    setShipToCustomerId(val);
                    const c = findCustomer(val);
                    if (c) {
                      setShipToName(c.name);
                      setShipTo(toDraftAddress(c.shipping_address ?? c.billing_address));
                    }
                  }}
                >
                  <option value="">Same as Sold-To</option>
                  {customerShipToLocations.length > 0 && (
                    <optgroup label="Customer Ship-To Locations">
                      {customerShipToLocations.map((loc) => (
                        <option key={loc.id} value={`loc:${loc.id}`}>
                          {loc.label}
                          {loc.is_default ? " (Default)" : ""}
                          {loc.address?.city
                            ? ` — ${loc.address.city}${loc.address.state ? `, ${loc.address.state}` : ""}`
                            : ""}
                        </option>
                      ))}
                    </optgroup>
                  )}
                  {customers.length > 0 && (
                    <optgroup label="Customer Accounts">
                      {customers.map((c) => (
                        <option key={c.id} value={c.id}>
                          {c.data.name} ({c.data.code || c.id})
                        </option>
                      ))}
                    </optgroup>
                  )}
                </select>
              ) : null}
              <input
                id="so-partner-ship"
                className="input"
                style={{ marginTop: customers.length > 0 || customerShipToLocations.length > 0 ? 4 : 0 }}
                value={shipToName}
                onChange={(e) => setShipToName(e.target.value)}
                placeholder="Receiving facility or dock name"
              />
            </div>

            <div className="field">
              <label htmlFor="so-partner-bill-select">
                Bill-To Account{showHanaTabs ? " (RE)" : ""}
              </label>
              {customers.length > 0 ? (
                <select
                  id="so-partner-bill-select"
                  data-testid="so-partner-bill-select"
                  className="select"
                  value={billToCustomerId}
                  onChange={(e) => {
                    const val = e.target.value;
                    setBillToCustomerId(val);
                    const c = findCustomer(val);
                    if (c) {
                      setBillToName(c.name);
                      setBillTo(toDraftAddress(c.billing_address ?? c.shipping_address));
                    }
                  }}
                >
                  <option value="">Same as Sold-To</option>
                  {customers.map((c) => (
                    <option key={c.id} value={c.id}>
                      {c.data.name} ({c.data.code || c.id})
                    </option>
                  ))}
                </select>
              ) : null}
              <input
                id="so-partner-bill"
                className="input"
                style={{ marginTop: customers.length > 0 ? 4 : 0 }}
                value={billToName}
                onChange={(e) => setBillToName(e.target.value)}
                placeholder="Invoice recipient"
              />
            </div>

            <div className="field">
              <label htmlFor="so-partner-payer-select">
                Payer Account ({showHanaTabs ? "RG — " : ""}Credit Exposure)
              </label>
              {customers.length > 0 ? (
                <select
                  id="so-partner-payer-select"
                  data-testid="so-partner-payer-select"
                  className="select"
                  value={payerCustomerId}
                  onChange={(e) => {
                    const val = e.target.value;
                    setPayerCustomerId(val);
                    const c = findCustomer(val);
                    if (c) setPayerName(c.name);
                  }}
                >
                  <option value="">Same as Sold-To</option>
                  {customers.map((c) => (
                    <option key={c.id} value={c.id}>
                      {c.data.name} ({c.data.code || c.id})
                      {c.data.credit_hold ? " [HOLD]" : ""}
                    </option>
                  ))}
                </select>
              ) : null}
              <input
                id="so-partner-payer"
                className="input"
                style={{ marginTop: customers.length > 0 ? 4 : 0 }}
                value={payerName}
                onChange={(e) => setPayerName(e.target.value)}
                placeholder="Paying entity"
              />
            </div>
          </div>
        </div>

        {/* Addresses */}
        <div className="so-address-grid">
          <div className="card">
            <div className="card-header">
              <span className="card-title" style={{ fontSize: "var(--text-sm)" }}>
                Ship-To Address
              </span>
              <button
                type="button"
                className="btn btn-ghost"
                style={{ fontSize: "var(--text-xs)", padding: "2px 6px" }}
                onClick={() => setShipTo({ ...billTo })}
              >
                <Copy size={11} />
                <span>Copy Bill-To</span>
              </button>
            </div>
            <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 8 }}>
              {customerShipToLocations.length > 0 && (
                <div className="field">
                  <label htmlFor="so-ship-to-saved-loc">Saved Ship-To Location</label>
                  <select
                    id="so-ship-to-saved-loc"
                    data-testid="so-ship-to-location-select"
                    className="select"
                    value={selectedShipToLocId}
                    onChange={(e) => {
                      const locId = e.target.value;
                      if (!locId) {
                        setSelectedShipToLocId("");
                        return;
                      }
                      const loc = customerShipToLocations.find((l) => l.id === locId);
                      if (loc) applyShipToLocation(loc);
                    }}
                  >
                    <option value="">Custom / Customer Default</option>
                    {customerShipToLocations.map((loc) => (
                      <option key={loc.id} value={loc.id}>
                        {loc.label}
                        {loc.is_default ? " (Default)" : ""}
                        {loc.address?.street ? ` · ${loc.address.street}` : ""}
                        {loc.address?.city ? `, ${loc.address.city}` : ""}
                      </option>
                    ))}
                  </select>
                </div>
              )}
              <div className="field">
                <label htmlFor="so-ship-street">Street</label>
                <input
                  id="so-ship-street"
                  className="input"
                  value={shipTo.street}
                  onChange={(e) => setShipTo((p) => ({ ...p, street: e.target.value }))}
                  placeholder="Street address"
                />
              </div>
              <div className="so-city">
                <input
                  className="input"
                  value={shipTo.city}
                  onChange={(e) => setShipTo((p) => ({ ...p, city: e.target.value }))}
                  placeholder="City"
                  aria-label="Ship-to city"
                />
                <input
                  className="input mono"
                  value={shipTo.state}
                  onChange={(e) => setShipTo((p) => ({ ...p, state: e.target.value }))}
                  placeholder="State"
                  aria-label="Ship-to state"
                />
                <input
                  className="input mono"
                  value={shipTo.postal_code}
                  onChange={(e) => setShipTo((p) => ({ ...p, postal_code: e.target.value }))}
                  placeholder="Postal"
                  aria-label="Ship-to postal code"
                />
                <input
                  className="input mono"
                  value={shipTo.country_iso2}
                  onChange={(e) => setShipTo((p) => ({ ...p, country_iso2: e.target.value }))}
                  placeholder="US"
                  aria-label="Ship-to country"
                />
              </div>
            </div>
          </div>

          <div className="card">
            <div className="card-header">
              <span className="card-title" style={{ fontSize: "var(--text-sm)" }}>
                Bill-To Address
              </span>
            </div>
            <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 8 }}>
              <div className="field">
                <label htmlFor="so-bill-street">Street</label>
                <input
                  id="so-bill-street"
                  className="input"
                  value={billTo.street}
                  onChange={(e) => setBillTo((p) => ({ ...p, street: e.target.value }))}
                  placeholder="Billing street address"
                />
              </div>
              <div className="so-city">
                <input
                  className="input"
                  value={billTo.city}
                  onChange={(e) => setBillTo((p) => ({ ...p, city: e.target.value }))}
                  placeholder="City"
                  aria-label="Bill-to city"
                />
                <input
                  className="input mono"
                  value={billTo.state}
                  onChange={(e) => setBillTo((p) => ({ ...p, state: e.target.value }))}
                  placeholder="State"
                  aria-label="Bill-to state"
                />
                <input
                  className="input mono"
                  value={billTo.postal_code}
                  onChange={(e) => setBillTo((p) => ({ ...p, postal_code: e.target.value }))}
                  placeholder="Postal"
                  aria-label="Bill-to postal code"
                />
                <input
                  className="input mono"
                  value={billTo.country_iso2}
                  onChange={(e) => setBillTo((p) => ({ ...p, country_iso2: e.target.value }))}
                  placeholder="US"
                  aria-label="Bill-to country"
                />
              </div>
            </div>
          </div>
        </div>

        </details>

        {/* Optional holds — editable only for roles with can_manage_credit_and_blocks */}
        {!inBrowserSample && caps.can_manage_credit_and_blocks ? (
          <div className="form-grid">
            <div className="field">
              <label htmlFor="so-delivery-block">Initial Delivery Block (Optional)</label>
              <input
                id="so-delivery-block"
                list="so-delivery-block-presets"
                className="input"
                value={deliveryBlock}
                onChange={(e) => setDeliveryBlock(e.target.value)}
                placeholder="No delivery hold"
              />
              <datalist id="so-delivery-block-presets">
                {DELIVERY_BLOCK_PRESETS.filter(Boolean).map((p) => (
                  <option key={p} value={p} />
                ))}
              </datalist>
            </div>

            <div className="field">
              <label htmlFor="so-billing-block">Initial Billing Block (Optional)</label>
              <input
                id="so-billing-block"
                list="so-billing-block-presets"
                className="input"
                value={billingBlock}
                onChange={(e) => setBillingBlock(e.target.value)}
                placeholder="No billing hold"
              />
              <datalist id="so-billing-block-presets">
                {BILLING_BLOCK_PRESETS.filter(Boolean).map((p) => (
                  <option key={p} value={p} />
                ))}
              </datalist>
            </div>
          </div>
        ) : (deliveryBlock.trim() || billingBlock.trim()) ? (() => {
          const engDel = isEngineeringBlockText(deliveryBlock);
          const creditBlocked =
            (editingOrder?.data.credit_status ?? "").toLowerCase() === "blocked" ||
            (Boolean(selectedPayerObj?.credit_hold) &&
              (editingOrder?.data.credit_status ?? "").toLowerCase() !== "released");
          const hasFinHold =
            Boolean(billingBlock.trim()) ||
            creditBlocked ||
            (Boolean(deliveryBlock.trim()) && !engDel);
          const releaseLabel =
            engDel && hasFinHold
              ? "Request Hold Release"
              : engDel
                ? "Request Engineering Release"
                : "Request Finance Release";
          const ownerTag =
            engDel && hasFinHold
              ? "Managed by Finance & Engineering"
              : engDel
                ? "Managed by Engineering"
                : "Managed by Finance / Operations";
          return (
            <div className="issue-row warn" data-testid="so-modal-holds-readonly">
              <div className="issue-head">
                <span>Active Order Holds (Read-Only)</span>
                <span className="issue-tag">{ownerTag}</span>
              </div>
              <div className="issue-desc">
                {deliveryBlock.trim() ? `Delivery block: ${deliveryBlock.trim()}` : "Delivery block: None"}
                {" · "}
                {billingBlock.trim() ? `Billing block: ${billingBlock.trim()}` : "Billing block: None"}
                {` — Use ${releaseLabel} on the order drawer to escalate hold changes.`}
              </div>
            </div>
          );
        })() : null}
      </form>
      {addCustomer && <NewCustomer live={isLiveServerConnected} tenant={tenant} company={company} customers={customers.map((c) => c.data)}
        onClose={() => setAddCustomer(false)} onCreated={(customer) => {
          applyCustomerDefaults(customer);
          for (const line of lines) {
            void lookupLinePrice(line.key, line.item_id, line.qty_ordered, customer.id, line.unit_price, !isEdit);
          }
          setAddCustomer(false);
        }} />}
    </DrawerModal>
  );
}
