import React, { useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  AlertTriangle,
  Calculator,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  Plus,
  Save,
  Tag,
  Trash2,
} from "lucide-react";
import { bomcadApi } from "../../api/client";
import { DrawerModal } from "../../components/DrawerModal";
import { RowActionMenu } from "../../components/RowActionMenu";
import { formatMoney, parseDecimal, todayIsoDate, countOf } from "../../lib/format";
import { useShowSapCodes } from "../../lib/preferences";
import { useCapabilities } from "../../state/AppStateContext";
import { CUSTOMER_TIER_OPTIONS } from "../../types/domain";
import type {
  ItemRecord,
  SalesDiscountRule,
  SalesPriceListDto,
  SalesPriceListEntry,
  SalesPriceLookupResponse,
} from "../../types/domain";
import type { ExtendedCustomerRecord } from "./SalesOrderModal";

export interface SalesPriceListsDrawerProps {
  open: boolean;
  onClose: () => void;
  tenant: string;
  company: string;
  isLiveServerConnected: boolean;
  customers: Array<{ id: string; version: number; data: ExtendedCustomerRecord }>;
  items: Array<{ id: string; version: number; data: ItemRecord }>;
  onToast: (toast: { tone: "ok" | "warn" | "error" | "info"; title: string; detail?: string }) => void;
  onError: (context: string, err: unknown) => void;
}

interface DraftPriceEntry {
  key: string;
  part_id: string;
  description: string;
  base_unit_price: string;
  max_discount_pct: string;
  tier2MinQty: string;
  tier2Price: string;
  tier3MinQty: string;
  tier3Price: string;
}

interface DraftDiscountRule {
  key: string;
  name: string;
  customer_tier: string;
  min_qty: string;
  discount_pct: string;
}

function normalizeCustomerTierOption(raw?: string | null): string {
  const trimmed = (raw ?? "").trim();
  if (!trimmed) return "";
  const lower = trimmed.toLowerCase();
  const matched = CUSTOMER_TIER_OPTIONS.find((opt) => opt.value.toLowerCase() === lower);
  if (matched) return matched.value;
  if (lower === "preferred") return "Silver";
  if (lower === "vip") return "Platinum";
  return trimmed.charAt(0).toUpperCase() + trimmed.slice(1);
}

function makeBlankEntry(): DraftPriceEntry {
  return {
    key: `pe-${Date.now()}-${Math.random().toString(36).slice(2, 6)}`,
    part_id: "",
    description: "",
    base_unit_price: "0.00",
    max_discount_pct: "15",
    tier2MinQty: "",
    tier2Price: "",
    tier3MinQty: "",
    tier3Price: "",
  };
}

export function SalesPriceListsDrawer({
  open,
  onClose,
  tenant,
  company,
  isLiveServerConnected,
  customers,
  items,
  onToast,
  onError,
}: SalesPriceListsDrawerProps) {
  const caps = useCapabilities();
  const [showSapCodes] = useShowSapCodes();
  const canManagePriceLists =
    !caps.is_agent &&
    (caps.can_manage_finance_master || caps.can_post_journal || caps.is_admin);
  const queryClient = useQueryClient();

  const priceListsQuery = useQuery({
    queryKey: ["sales-price-lists", tenant, company],
    queryFn: () => bomcadApi.listSalesPriceLists(tenant, company),
    enabled: open && isLiveServerConnected,
    retry: false,
  });

  const priceLists = useMemo(() => priceListsQuery.data?.price_lists ?? [], [priceListsQuery.data]);
  const [expandedListId, setExpandedListId] = useState<string | null>(null);
  const itemById = useMemo(() => {
    const map = new Map<string, ItemRecord>();
    for (const it of items) {
      map.set(it.id, it.data);
      if (it.data.id) map.set(it.data.id, it.data);
      if (it.data.sku) map.set(it.data.sku, it.data);
    }
    return map;
  }, [items]);
  const toggleExpandedList = (id: string) =>
    setExpandedListId((prev) => (prev === id ? null : id));

  // Editor state
  const [editingMode, setEditingMode] = useState(false);
  const [listId, setListId] = useState("PL-STANDARD");
  const [listName, setListName] = useState("Standard Commercial Price List");
  const [currency, setCurrency] = useState("USD");
  const [validFrom, setValidFrom] = useState(todayIsoDate);
  const [validTo, setValidTo] = useState("");
  const [entries, setEntries] = useState<DraftPriceEntry[]>([makeBlankEntry()]);
  const [discountRules, setDiscountRules] = useState<DraftDiscountRule[]>([]);
  const [savingList, setSavingList] = useState(false);

  // Live price lookup tester state
  const [lookupCustomerId, setLookupCustomerId] = useState("");
  const [lookupPriceListId, setLookupPriceListId] = useState("");
  const [lookupPartId, setLookupPartId] = useState("");
  const [lookupQty, setLookupQty] = useState("10");
  const [lookupProposedPrice, setLookupProposedPrice] = useState("");
  const [lookingUp, setLookingUp] = useState(false);
  const [lookupResult, setLookupResult] = useState<SalesPriceLookupResponse | null>(null);

  const openCreateEditor = () => {
    if (!canManagePriceLists) return;
    setListId(`PL-${priceLists.length + 1}`);
    setListName("New Volume Price List");
    setCurrency("USD");
    setValidFrom(todayIsoDate());
    setValidTo("");
    const firstItem = items[0]?.data;
    setEntries([
      {
        ...makeBlankEntry(),
        part_id: firstItem?.id ?? "",
        description: firstItem?.name ?? "",
        base_unit_price: firstItem?.default_sell_price
          ? parseDecimal(firstItem.default_sell_price).toFixed(2)
          : "100.00",
      },
    ]);
    setDiscountRules([]);
    setEditingMode(true);
  };

  const openEditPriceList = (pl: SalesPriceListDto) => {
    if (!canManagePriceLists) return;
    setListId(pl.id);
    setListName(pl.name);
    setCurrency(pl.currency || "USD");
    setValidFrom(pl.valid_from ?? "");
    setValidTo(pl.valid_to ?? "");
    const rawEntries = Object.values(pl.entries ?? {});
    setEntries(
      rawEntries.length > 0
        ? rawEntries.map((e, idx) => {
            const tiers = e.volume_tiers ?? [];
            return {
              key: `edit-pe-${idx}-${e.part_id}`,
              part_id: e.part_id,
              description: e.description ?? "",
              base_unit_price: String(e.base_unit_price ?? "0.00"),
              max_discount_pct: String(e.max_discount_pct ?? "15"),
              tier2MinQty: tiers[0] ? String(tiers[0].min_qty) : "",
              tier2Price: tiers[0] ? String(tiers[0].unit_price) : "",
              tier3MinQty: tiers[1] ? String(tiers[1].min_qty) : "",
              tier3Price: tiers[1] ? String(tiers[1].unit_price) : "",
            };
          })
        : [makeBlankEntry()],
    );
    setDiscountRules(
      (pl.discount_rules ?? []).map((r, idx) => ({
        key: `dr-${idx}-${r.name}`,
        name: r.name,
        customer_tier: normalizeCustomerTierOption(r.customer_tier),
        min_qty: r.min_qty !== undefined ? String(r.min_qty) : "",
        discount_pct: String(r.discount_pct ?? "0"),
      })),
    );
    setEditingMode(true);
  };

  const handleSavePriceList = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!isLiveServerConnected || !canManagePriceLists) return;
    if (!listId.trim() || !listName.trim()) {
      onToast({ tone: "error", title: "Enter a Price List ID and Name." });
      return;
    }

    const entriesMap: Record<string, SalesPriceListEntry> = {};
    for (const row of entries) {
      const pid = row.part_id.trim();
      if (!pid) continue;
      const volume_tiers = [];
      if (parseDecimal(row.tier2MinQty) > 0 && parseDecimal(row.tier2Price) > 0) {
        volume_tiers.push({
          min_qty: row.tier2MinQty.trim(),
          unit_price: parseDecimal(row.tier2Price).toFixed(2),
        });
      }
      if (parseDecimal(row.tier3MinQty) > 0 && parseDecimal(row.tier3Price) > 0) {
        volume_tiers.push({
          min_qty: row.tier3MinQty.trim(),
          unit_price: parseDecimal(row.tier3Price).toFixed(2),
        });
      }
      entriesMap[pid] = {
        part_id: pid,
        description: row.description.trim() || undefined,
        base_unit_price: parseDecimal(row.base_unit_price).toFixed(2),
        max_discount_pct: parseDecimal(row.max_discount_pct).toFixed(2),
        volume_tiers,
      };
    }

    const rulesPayload: SalesDiscountRule[] = discountRules
      .filter((r) => r.name.trim() && parseDecimal(r.discount_pct) > 0)
      .map((r) => ({
        name: r.name.trim(),
        customer_tier: r.customer_tier.trim() || undefined,
        min_qty: parseDecimal(r.min_qty) > 0 ? r.min_qty.trim() : undefined,
        discount_pct: parseDecimal(r.discount_pct).toFixed(2),
      }));

    setSavingList(true);
    try {
      await bomcadApi.upsertSalesPriceList(tenant, {
        company,
        id: listId.trim(),
        name: listName.trim(),
        currency: currency.trim().toUpperCase() || "USD",
        valid_from: validFrom.trim() || undefined,
        valid_to: validTo.trim() || undefined,
        entries: entriesMap,
        discount_rules: rulesPayload,
      });
      await queryClient.invalidateQueries({ queryKey: ["sales-price-lists", tenant] });
      onToast({
        tone: "ok",
        title: `Saved Price List ${listId.trim()}`,
        detail: `${countOf(Object.keys(entriesMap).length, "part price")} and ${countOf(rulesPayload.length, "discount rule")}.`,
      });
      setEditingMode(false);
    } catch (err) {
      onError(`Save price list ${listId.trim()}`, err);
    } finally {
      setSavingList(false);
    }
  };

  const handleRunLookup = async (e: React.FormEvent) => {
    e.preventDefault();
    const targetPart = lookupPartId.trim() || items[0]?.data?.id || items[0]?.id || "";
    if (!targetPart || !isLiveServerConnected) return;
    setLookingUp(true);
    try {
      const res = await bomcadApi.lookupSalesPrice(tenant, {
        company,
        customer_id: lookupCustomerId || undefined,
        price_list_id: lookupPriceListId || undefined,
        part_id: targetPart,
        qty: Math.max(1, parseDecimal(lookupQty) || 1),
        proposed_unit_price: lookupProposedPrice.trim()
          ? parseDecimal(lookupProposedPrice).toFixed(2)
          : undefined,
      });
      setLookupResult(res);
    } catch (err) {
      onError("Price lookup", err);
    } finally {
      setLookingUp(false);
    }
  };

  return (
    <DrawerModal
      open={open}
      onClose={onClose}
      variant="drawer"
      width="xl"
      testId="sales-price-lists-drawer"
      title={
        showSapCodes
          ? "Sales Price Lists & Margin Floors (VK11)"
          : "Sales Price Lists & Margin Floors"
      }
      subtitle={
        canManagePriceLists
          ? "Maintain tiered customer pricing, quantity breaks, discount caps, and verify net margin floors."
          : "Look up tiered customer pricing, quantity breaks, discount caps, and verify net margin floors."
      }
      footer={
        <div
          style={{
            display: "flex",
            justifyContent: "space-between",
            alignItems: "center",
            width: "100%",
            gap: 8,
          }}
        >
          {canManagePriceLists ? (
            <button
              type="button"
              className="btn"
              data-testid="vk11-new-price-list-btn"
              disabled={!isLiveServerConnected}
              onClick={openCreateEditor}
            >
              <Plus size={13} />
              <span>New Price List</span>
            </button>
          ) : (
            <span
              className="cell-muted"
              style={{ fontSize: "var(--text-xs)" }}
              data-testid="vk11-finance-only-note"
            >
              Price lists and discount caps are managed by Finance.
            </span>
          )}
          <button type="button" className="btn" onClick={onClose}>
            Done
          </button>
        </div>
      }
    >
      <div style={{ display: "flex", flexDirection: "column", gap: "var(--gap-md)" }}>
        {!isLiveServerConnected ? (
          <div className="blocker-banner blocker-banner--warning">
            <span className="blocker-banner-detail">
              Connect to your live workspace to manage customer price lists and test margin floors.
            </span>
          </div>
        ) : (
          <>
            {/* Live Price Lookup & Margin Check */}
            <div className="card" data-testid="vk11-price-lookup-card">
              <div className="card-header">
                <h3 className="card-title" style={{ fontSize: "var(--text-sm)" }}>
                  <Calculator size={13} />
                  <span>Live Price &amp; Margin Floor Check</span>
                </h3>
                <span className="badge badge-teal">Instant Lookup</span>
              </div>
              <form
                onSubmit={(e) => void handleRunLookup(e)}
                className="card-body"
                style={{ display: "flex", flexDirection: "column", gap: 10 }}
              >
                <div className="form-grid">
                  <div className="field">
                    <label htmlFor="vk11-lookup-part">Part</label>
                    <select
                      id="vk11-lookup-part"
                      data-testid="vk11-lookup-part-select"
                      className="select"
                      value={lookupPartId}
                      onChange={(e) => setLookupPartId(e.target.value)}
                    >
                      <option value="">Select part…</option>
                      {items.map((it) => (
                        <option key={it.id} value={it.data.id || it.id}>
                          {it.data.sku || it.id} — {it.data.name}
                        </option>
                      ))}
                    </select>
                  </div>
                  <div className="field">
                    <label htmlFor="vk11-lookup-cust">Customer (Optional)</label>
                    <select
                      id="vk11-lookup-cust"
                      className="select"
                      value={lookupCustomerId}
                      onChange={(e) => setLookupCustomerId(e.target.value)}
                    >
                      <option value="">Any customer</option>
                      {customers.map((c) => (
                        <option key={c.id} value={c.id}>
                          {c.data.name}
                          {c.data.customer_tier ? ` [${c.data.customer_tier}]` : ""}
                        </option>
                      ))}
                    </select>
                  </div>
                  <div className="field">
                    <label htmlFor="vk11-lookup-pl">Price List Override</label>
                    <select
                      id="vk11-lookup-pl"
                      className="select"
                      value={lookupPriceListId}
                      onChange={(e) => setLookupPriceListId(e.target.value)}
                    >
                      <option value="">Auto (Customer default)</option>
                      {priceLists.map((pl) => (
                        <option key={pl.id} value={pl.id}>
                          {pl.name} ({pl.id})
                        </option>
                      ))}
                    </select>
                  </div>
                  <div className="field">
                    <label htmlFor="vk11-lookup-qty">Quantity</label>
                    <input
                      id="vk11-lookup-qty"
                      type="number"
                      min={1}
                      step="any"
                      className="input mono num"
                      value={lookupQty}
                      onChange={(e) => setLookupQty(e.target.value)}
                    />
                  </div>
                  <div className="field">
                    <label htmlFor="vk11-lookup-proposed">Proposed Unit Price (Optional)</label>
                    <input
                      id="vk11-lookup-proposed"
                      type="number"
                      min={0}
                      step="0.01"
                      className="input mono num"
                      value={lookupProposedPrice}
                      onChange={(e) => setLookupProposedPrice(e.target.value)}
                      placeholder="e.g. 540.00"
                    />
                  </div>
                </div>
                <div style={{ display: "flex", justifyContent: "flex-end" }}>
                  <button
                    type="submit"
                    className="btn btn-primary"
                    data-testid="vk11-lookup-submit-btn"
                    disabled={lookingUp || (!lookupPartId && items.length === 0)}
                  >
                    <Calculator size={13} />
                    <span>{lookingUp ? "Calculating…" : "Check Net Price & Margin"}</span>
                  </button>
                </div>

                {lookupResult && (
                  <div
                    className={`blocker-banner ${
                      lookupResult.below_margin_floor || lookupResult.requires_pricing_approval
                        ? "blocker-banner--error"
                        : "blocker-banner--ok"
                    }`}
                    data-testid="vk11-lookup-result"
                  >
                    <div style={{ display: "flex", alignItems: "flex-start", gap: 8, width: "100%" }}>
                      {lookupResult.below_margin_floor || lookupResult.requires_pricing_approval ? (
                        <AlertTriangle size={15} style={{ color: "var(--status-red)", marginTop: 2, flexShrink: 0 }} />
                      ) : (
                        <CheckCircle2 size={15} style={{ color: "var(--status-green)", marginTop: 2, flexShrink: 0 }} />
                      )}
                      <div style={{ flex: 1 }}>
                        <div className="blocker-banner-title">
                          Net Unit Price: {formatMoney(lookupResult.net_unit_price, lookupResult.currency)} · Margin{" "}
                          {parseDecimal(lookupResult.margin_pct).toFixed(1)}%
                          {lookupResult.below_margin_floor && " — Below Margin Floor!"}
                        </div>
                        <div className="blocker-banner-detail mono">
                          List {formatMoney(lookupResult.list_price, lookupResult.currency)} · Volume Tier{" "}
                          {formatMoney(lookupResult.volume_tier_price, lookupResult.currency)} · Floor{" "}
                          {formatMoney(lookupResult.floor_unit_price, lookupResult.currency)} · Cost{" "}
                          {formatMoney(lookupResult.unit_cost, lookupResult.currency)} · Discount{" "}
                          {lookupResult.applied_discount_pct}% (cap {lookupResult.max_discount_pct}%)
                        </div>
                        {lookupResult.applied_rules.length > 0 && (
                          <div className="blocker-banner-detail">
                            Applied rules:{" "}
                            {lookupResult.applied_rules
                              .map((r) => (showSapCodes ? r : r.replace(/^VK11:\s*/i, "")))
                              .join(", ")}
                          </div>
                        )}
                      </div>
                    </div>
                  </div>
                )}
              </form>
            </div>

            {/* Price List Editor Form */}
            {editingMode && canManagePriceLists && (
              <form
                onSubmit={(e) => void handleSavePriceList(e)}
                className="card"
                data-testid="vk11-price-list-editor"
              >
                <div className="card-header">
                  <h3 className="card-title" style={{ fontSize: "var(--text-sm)" }}>
                    <Tag size={13} />
                    <span>Edit Price List — {listId}</span>
                  </h3>
                  <button
                    type="button"
                    className="btn btn-ghost"
                    onClick={() => setEditingMode(false)}
                  >
                    Cancel
                  </button>
                </div>
                <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 12 }}>
                  <div className="form-grid">
                    <div className="field">
                      <label htmlFor="pl-id">Price List Code</label>
                      <input
                        id="pl-id"
                        data-testid="vk11-id-input"
                        className="input mono"
                        value={listId}
                        onChange={(e) => setListId(e.target.value)}
                        required
                      />
                    </div>
                    <div className="field">
                      <label htmlFor="pl-name">Name</label>
                      <input
                        id="pl-name"
                        data-testid="vk11-name-input"
                        className="input"
                        value={listName}
                        onChange={(e) => setListName(e.target.value)}
                        required
                      />
                    </div>
                    <div className="field">
                      <label htmlFor="pl-ccy">Currency</label>
                      <select
                        id="pl-ccy"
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
                      <label htmlFor="pl-from">Valid From</label>
                      <input
                        id="pl-from"
                        type="date"
                        className="input mono"
                        value={validFrom}
                        onChange={(e) => setValidFrom(e.target.value)}
                      />
                    </div>
                    <div className="field">
                      <label htmlFor="pl-to">Valid Until (Optional)</label>
                      <input
                        id="pl-to"
                        type="date"
                        className="input mono"
                        value={validTo}
                        onChange={(e) => setValidTo(e.target.value)}
                      />
                    </div>
                  </div>

                  {/* Part Price Rows */}
                  <div>
                    <div
                      style={{
                        display: "flex",
                        justifyContent: "space-between",
                        alignItems: "center",
                        marginBottom: 6,
                      }}
                    >
                      <span className="kpi-label">Part Prices &amp; Volume Breaks</span>
                      <button
                        type="button"
                        className="btn"
                        style={{ fontSize: "var(--text-xs)", padding: "2px 8px" }}
                        onClick={() => setEntries((prev) => [...prev, makeBlankEntry()])}
                      >
                        <Plus size={11} />
                        <span>Add Part</span>
                      </button>
                    </div>
                    <div className="table-wrap">
                      <table className="data-table">
                        <thead>
                          <tr>
                            <th>Part</th>
                            <th className="align-right">Base Price</th>
                            <th className="align-right">Max Disc %</th>
                            <th className="align-right">Break 1 Qty</th>
                            <th className="align-right">Break 1 Price</th>
                            <th className="align-right">Break 2 Qty</th>
                            <th className="align-right">Break 2 Price</th>
                            <th style={{ width: 36 }} />
                          </tr>
                        </thead>
                        <tbody>
                          {entries.map((row) => (
                            <tr key={row.key} style={{ cursor: "default" }}>
                              <td>
                                {items.length > 0 ? (
                                  <select
                                    className="select"
                                    value={row.part_id}
                                    onChange={(e) => {
                                      const val = e.target.value;
                                      const found = items.find((i) => (i.data.id || i.id) === val);
                                      setEntries((prev) =>
                                        prev.map((r) =>
                                          r.key === row.key
                                            ? {
                                                ...r,
                                                part_id: val,
                                                description: found?.data.name ?? r.description,
                                                base_unit_price:
                                                  found && parseDecimal(found.data.default_sell_price) > 0
                                                    ? parseDecimal(found.data.default_sell_price).toFixed(2)
                                                    : r.base_unit_price,
                                              }
                                            : r,
                                        ),
                                      );
                                    }}
                                  >
                                    <option value="">Select part…</option>
                                    {items.map((it) => (
                                      <option key={it.id} value={it.data.id || it.id}>
                                        {it.data.sku || it.id} — {it.data.name}
                                      </option>
                                    ))}
                                  </select>
                                ) : (
                                  <input
                                    className="input mono"
                                    value={row.part_id}
                                    onChange={(e) =>
                                      setEntries((prev) =>
                                        prev.map((r) =>
                                          r.key === row.key ? { ...r, part_id: e.target.value } : r,
                                        ),
                                      )
                                    }
                                    placeholder="Part ID"
                                  />
                                )}
                              </td>
                              <td>
                                <input
                                  type="number"
                                  step="0.01"
                                  className="input mono num"
                                  value={row.base_unit_price}
                                  onChange={(e) =>
                                    setEntries((prev) =>
                                      prev.map((r) =>
                                        r.key === row.key ? { ...r, base_unit_price: e.target.value } : r,
                                      ),
                                    )
                                  }
                                />
                              </td>
                              <td>
                                <input
                                  type="number"
                                  step="0.5"
                                  className="input mono num"
                                  value={row.max_discount_pct}
                                  onChange={(e) =>
                                    setEntries((prev) =>
                                      prev.map((r) =>
                                        r.key === row.key ? { ...r, max_discount_pct: e.target.value } : r,
                                      ),
                                    )
                                  }
                                />
                              </td>
                              <td>
                                <input
                                  type="number"
                                  className="input mono num"
                                  placeholder="e.g. 25"
                                  value={row.tier2MinQty}
                                  onChange={(e) =>
                                    setEntries((prev) =>
                                      prev.map((r) =>
                                        r.key === row.key ? { ...r, tier2MinQty: e.target.value } : r,
                                      ),
                                    )
                                  }
                                />
                              </td>
                              <td>
                                <input
                                  type="number"
                                  step="0.01"
                                  className="input mono num"
                                  placeholder="Price"
                                  value={row.tier2Price}
                                  onChange={(e) =>
                                    setEntries((prev) =>
                                      prev.map((r) =>
                                        r.key === row.key ? { ...r, tier2Price: e.target.value } : r,
                                      ),
                                    )
                                  }
                                />
                              </td>
                              <td>
                                <input
                                  type="number"
                                  className="input mono num"
                                  placeholder="e.g. 100"
                                  value={row.tier3MinQty}
                                  onChange={(e) =>
                                    setEntries((prev) =>
                                      prev.map((r) =>
                                        r.key === row.key ? { ...r, tier3MinQty: e.target.value } : r,
                                      ),
                                    )
                                  }
                                />
                              </td>
                              <td>
                                <input
                                  type="number"
                                  step="0.01"
                                  className="input mono num"
                                  placeholder="Price"
                                  value={row.tier3Price}
                                  onChange={(e) =>
                                    setEntries((prev) =>
                                      prev.map((r) =>
                                        r.key === row.key ? { ...r, tier3Price: e.target.value } : r,
                                      ),
                                    )
                                  }
                                />
                              </td>
                              <td>
                                <button
                                  type="button"
                                  className="btn btn-icon btn-ghost"
                                  disabled={entries.length <= 1}
                                  onClick={() =>
                                    setEntries((prev) => prev.filter((r) => r.key !== row.key))
                                  }
                                  aria-label="Remove price entry"
                                >
                                  <Trash2 size={12} />
                                </button>
                              </td>
                            </tr>
                          ))}
                        </tbody>
                      </table>
                    </div>
                  </div>

                  {/* Customer-Tier Discount Rules */}
                  <div>
                    <div
                      style={{
                        display: "flex",
                        justifyContent: "space-between",
                        alignItems: "center",
                        marginBottom: 6,
                      }}
                    >
                      <span className="kpi-label">Customer-Tier Discount Rules</span>
                      <button
                        type="button"
                        className="btn"
                        style={{ fontSize: "var(--text-xs)", padding: "2px 8px" }}
                        onClick={() =>
                          setDiscountRules((prev) => [
                            ...prev,
                            {
                              key: `dr-${Date.now()}`,
                              name: "Gold Account Discount",
                              customer_tier: "Gold",
                              min_qty: "",
                              discount_pct: "5",
                            },
                          ])
                        }
                      >
                        <Plus size={11} />
                        <span>Add Discount Rule</span>
                      </button>
                    </div>
                    {discountRules.map((rule) => (
                      <div
                        key={rule.key}
                        style={{
                          display: "grid",
                          gridTemplateColumns: "1.4fr 1fr 90px 90px 36px",
                          gap: 6,
                          marginBottom: 6,
                        }}
                      >
                        <input
                          className="input"
                          value={rule.name}
                          onChange={(e) =>
                            setDiscountRules((prev) =>
                              prev.map((r) =>
                                r.key === rule.key ? { ...r, name: e.target.value } : r,
                              ),
                            )
                          }
                          placeholder="Rule name"
                        />
                        <select
                          className="select"
                          aria-label="Customer tier"
                          data-testid={`vk11-rule-tier-${rule.key}`}
                          value={rule.customer_tier}
                          onChange={(e) =>
                            setDiscountRules((prev) =>
                              prev.map((r) =>
                                r.key === rule.key ? { ...r, customer_tier: e.target.value } : r,
                              ),
                            )
                          }
                        >
                          <option value="">All Tiers</option>
                          {CUSTOMER_TIER_OPTIONS.map((opt) => (
                            <option key={opt.value} value={opt.value}>
                              {opt.label}
                            </option>
                          ))}
                          {rule.customer_tier &&
                            !CUSTOMER_TIER_OPTIONS.some((opt) => opt.value === rule.customer_tier) && (
                              <option value={rule.customer_tier}>{rule.customer_tier}</option>
                            )}
                        </select>
                        <input
                          type="number"
                          className="input mono num"
                          value={rule.min_qty}
                          onChange={(e) =>
                            setDiscountRules((prev) =>
                              prev.map((r) =>
                                r.key === rule.key ? { ...r, min_qty: e.target.value } : r,
                              ),
                            )
                          }
                          placeholder="Min qty"
                        />
                        <input
                          type="number"
                          step="0.5"
                          className="input mono num"
                          value={rule.discount_pct}
                          onChange={(e) =>
                            setDiscountRules((prev) =>
                              prev.map((r) =>
                                r.key === rule.key ? { ...r, discount_pct: e.target.value } : r,
                              ),
                            )
                          }
                          placeholder="% off"
                        />
                        <button
                          type="button"
                          className="btn btn-icon btn-ghost"
                          onClick={() =>
                            setDiscountRules((prev) => prev.filter((r) => r.key !== rule.key))
                          }
                          aria-label="Remove rule"
                        >
                          <Trash2 size={12} />
                        </button>
                      </div>
                    ))}
                  </div>

                  <div style={{ display: "flex", justifyContent: "flex-end", gap: 8 }}>
                    <button
                      type="button"
                      className="btn"
                      onClick={() => setEditingMode(false)}
                    >
                      Cancel
                    </button>
                    <button
                      type="submit"
                      className="btn btn-primary"
                      data-testid="vk11-save-btn"
                      disabled={savingList || !canManagePriceLists}
                    >
                      <Save size={13} />
                      <span>{savingList ? "Saving…" : "Save Price List"}</span>
                    </button>
                  </div>
                </div>
              </form>
            )}

            {/* Existing Price Lists */}
            <div className="card">
              <div className="card-header">
                <h3 className="card-title" style={{ fontSize: "var(--text-sm)" }}>
                  <Tag size={13} />
                  <span>Active Price Lists</span>
                </h3>
                <span className="badge badge-teal mono">{priceLists.length}</span>
              </div>
              {priceListsQuery.isLoading ? (
                <div className="card-body" style={{ fontSize: "var(--text-sm)", color: "var(--text-muted)" }}>
                  Loading price lists…
                </div>
              ) : priceLists.length === 0 ? (
                <div
                  className="card-body"
                  style={{
                    display: "flex",
                    alignItems: "center",
                    justifyContent: "space-between",
                    flexWrap: "wrap",
                    gap: 12,
                  }}
                >
                  <span style={{ fontSize: "var(--text-sm)", color: "var(--text-muted)" }}>
                    {canManagePriceLists
                      ? "No price lists configured yet. Define tiered pricing and discount caps."
                      : "No price lists configured yet. Finance manages commercial price lists and discount caps."}
                  </span>
                  {canManagePriceLists && (
                    <button
                      type="button"
                      className="btn btn-primary"
                      data-testid="price-lists-empty-create-btn"
                      disabled={!isLiveServerConnected}
                      onClick={openCreateEditor}
                    >
                      <Plus size={13} />
                      <span>New Price List</span>
                    </button>
                  )}
                </div>
              ) : (
                <div className="table-wrap">
                  <table className="data-table">
                    <thead>
                      <tr>
                        <th>Price List</th>
                        <th>Currency</th>
                        <th>Validity</th>
                        <th className="align-right">Parts</th>
                        <th className="align-right">Discount Rules</th>
                        <th className="align-right">Actions</th>
                      </tr>
                    </thead>
                    <tbody>
                      {priceLists.map((pl) => {
                        const isExpanded = expandedListId === pl.id;
                        const sheetEntries = Object.values(pl.entries ?? {}).sort((a, b) =>
                          a.part_id.localeCompare(b.part_id),
                        );
                        const sheetRules = pl.discount_rules ?? [];
                        return (
                          <React.Fragment key={pl.id}>
                            <tr
                              style={{ cursor: "pointer" }}
                              onClick={() => toggleExpandedList(pl.id)}
                            >
                              <td>
                                <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
                                  {isExpanded ? (
                                    <ChevronDown size={13} style={{ color: "var(--text-muted)", flexShrink: 0 }} />
                                  ) : (
                                    <ChevronRight size={13} style={{ color: "var(--text-muted)", flexShrink: 0 }} />
                                  )}
                                  <div>
                                    <div style={{ fontWeight: 650 }}>{pl.name}</div>
                                    <div className="mono" style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                                      {pl.id}
                                    </div>
                                  </div>
                                </div>
                              </td>
                              <td className="mono">{pl.currency}</td>
                              <td className="mono date-cell" style={{ fontSize: "var(--text-xs)" }}>
                                {pl.valid_from || "Always"} → {pl.valid_to || "Open"}
                              </td>
                              <td className="align-right mono num">{sheetEntries.length}</td>
                              <td className="align-right mono num">{sheetRules.length}</td>
                              <td className="r">
                                <RowActionMenu
                                  primary={{
                                    label: isExpanded ? "Hide" : "View",
                                    testId: `price-list-view-${pl.id}`,
                                    onClick: () => toggleExpandedList(pl.id),
                                  }}
                                  secondary={
                                    canManagePriceLists
                                      ? {
                                          label: "Edit",
                                          testId: `price-list-edit-${pl.id}`,
                                          onClick: () => openEditPriceList(pl),
                                        }
                                      : {
                                          label: "Test in Lookup",
                                          onClick: () => setLookupPriceListId(pl.id),
                                        }
                                  }
                                  overflow={
                                    canManagePriceLists
                                      ? [
                                          {
                                            label: "Test in Lookup",
                                            onClick: () => setLookupPriceListId(pl.id),
                                          },
                                        ]
                                      : []
                                  }
                                  menuLabel={`Actions for price list ${pl.name}`}
                                />
                              </td>
                            </tr>
                            {isExpanded && (
                              <tr
                                key={`${pl.id}-sheet`}
                                data-testid={`price-list-sheet-${pl.id}`}
                                style={{ cursor: "default", background: "var(--bg-subtle, var(--bg-panel))" }}
                              >
                                <td colSpan={6} style={{ padding: "12px 14px" }}>
                                  <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
                                    <div
                                      style={{
                                        display: "flex",
                                        alignItems: "center",
                                        justifyContent: "space-between",
                                        flexWrap: "wrap",
                                        gap: 8,
                                      }}
                                    >
                                      <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
                                        <span style={{ fontWeight: 650, fontSize: "var(--text-sm)" }}>
                                          {pl.name}
                                        </span>
                                        <span className="badge badge-neutral mono">{pl.id}</span>
                                        <span className="badge badge-teal mono">{pl.currency}</span>
                                        {!canManagePriceLists && (
                                          <span className="badge badge-neutral">Read-only</span>
                                        )}
                                      </div>
                                      <span className="mono cell-muted" style={{ fontSize: "var(--text-xs)" }}>
                                        Valid {pl.valid_from || "Always"} → {pl.valid_to || "Open"}
                                      </span>
                                    </div>

                                    <div>
                                      <div className="kpi-label" style={{ marginBottom: 6 }}>
                                        Part Prices, Volume Breaks &amp; Margin Caps ({sheetEntries.length})
                                      </div>
                                      {sheetEntries.length === 0 ? (
                                        <div className="cell-muted" style={{ fontSize: "var(--text-xs)" }}>
                                          No part prices configured on this price list.
                                        </div>
                                      ) : (
                                        <div className="table-wrap">
                                          <table className="data-table">
                                            <thead>
                                              <tr>
                                                <th>Part</th>
                                                <th className="align-right">Base Price</th>
                                                <th>Volume Breaks</th>
                                                <th className="align-right">Max Disc %</th>
                                                <th className="align-right">Min Floor</th>
                                                <th className="align-right">Lookup</th>
                                              </tr>
                                            </thead>
                                            <tbody>
                                              {sheetEntries.map((entry) => {
                                                const catalogItem = itemById.get(entry.part_id);
                                                const desc = entry.description || catalogItem?.name || "";
                                                const basePrice = parseDecimal(entry.base_unit_price);
                                                const maxDiscPct = Math.min(
                                                  100,
                                                  Math.max(0, parseDecimal(entry.max_discount_pct ?? 0)),
                                                );
                                                const minFloor = basePrice * (1 - maxDiscPct / 100);
                                                const sortedTiers = [...(entry.volume_tiers ?? [])].sort(
                                                  (a, b) => parseDecimal(a.min_qty) - parseDecimal(b.min_qty),
                                                );
                                                return (
                                                  <tr key={entry.part_id} style={{ cursor: "default" }}>
                                                    <td>
                                                      <div className="mono" style={{ fontWeight: 600 }}>
                                                        {entry.part_id}
                                                      </div>
                                                      {desc && (
                                                        <div
                                                          className="cell-muted"
                                                          style={{ fontSize: "var(--text-xs)" }}
                                                        >
                                                          {desc}
                                                        </div>
                                                      )}
                                                    </td>
                                                    <td className="align-right mono num">
                                                      {formatMoney(basePrice, pl.currency)}
                                                      {entry.unit ? (
                                                        <span className="cell-muted">/{entry.unit}</span>
                                                      ) : null}
                                                    </td>
                                                    <td>
                                                      {sortedTiers.length > 0 ? (
                                                        <div style={{ display: "flex", gap: 4, flexWrap: "wrap" }}>
                                                          {sortedTiers.map((tier, tidx) => (
                                                            <span
                                                              key={`${entry.part_id}-tier-${tidx}`}
                                                              className="badge badge-neutral mono"
                                                            >
                                                              {String(tier.min_qty)}+ →{" "}
                                                              {formatMoney(tier.unit_price, pl.currency)}
                                                            </span>
                                                          ))}
                                                        </div>
                                                      ) : (
                                                        <span className="cell-muted">—</span>
                                                      )}
                                                    </td>
                                                    <td className="align-right mono num">
                                                      {entry.max_discount_pct !== undefined &&
                                                      entry.max_discount_pct !== null
                                                        ? `${maxDiscPct.toFixed(1)}%`
                                                        : "—"}
                                                    </td>
                                                    <td className="align-right mono num">
                                                      {formatMoney(minFloor, pl.currency)}
                                                    </td>
                                                    <td className="r">
                                                      <button
                                                        type="button"
                                                        className="row-act-btn"
                                                        onClick={() => {
                                                          setLookupPriceListId(pl.id);
                                                          setLookupPartId(entry.part_id);
                                                        }}
                                                      >
                                                        Test
                                                      </button>
                                                    </td>
                                                  </tr>
                                                );
                                              })}
                                            </tbody>
                                          </table>
                                        </div>
                                      )}
                                    </div>

                                    <div>
                                      <div className="kpi-label" style={{ marginBottom: 6 }}>
                                        Discount Rules ({sheetRules.length})
                                      </div>
                                      {sheetRules.length === 0 ? (
                                        <div className="cell-muted" style={{ fontSize: "var(--text-xs)" }}>
                                          No customer-tier discount rules configured on this price list.
                                        </div>
                                      ) : (
                                        <div className="table-wrap">
                                          <table className="data-table">
                                            <thead>
                                              <tr>
                                                <th>Rule</th>
                                                <th>Customer Tier</th>
                                                <th>Part</th>
                                                <th className="align-right">Min Qty</th>
                                                <th className="align-right">Discount</th>
                                                <th>Validity</th>
                                              </tr>
                                            </thead>
                                            <tbody>
                                              {sheetRules.map((rule, ridx) => (
                                                <tr key={`${pl.id}-rule-${ridx}`} style={{ cursor: "default" }}>
                                                  <td style={{ fontWeight: 550 }}>{rule.name}</td>
                                                  <td>
                                                    {rule.customer_tier
                                                      ? normalizeCustomerTierOption(rule.customer_tier)
                                                      : "All Tiers"}
                                                  </td>
                                                  <td className="mono">{rule.part_id || "All Parts"}</td>
                                                  <td className="align-right mono num">
                                                    {rule.min_qty !== undefined &&
                                                    rule.min_qty !== null &&
                                                    String(rule.min_qty).trim() !== ""
                                                      ? String(rule.min_qty)
                                                      : "Any"}
                                                  </td>
                                                  <td className="align-right mono num">
                                                    -{parseDecimal(rule.discount_pct).toFixed(1)}%
                                                  </td>
                                                  <td className="mono cell-muted" style={{ fontSize: "var(--text-xs)" }}>
                                                    {rule.valid_from || rule.valid_to
                                                      ? `${rule.valid_from || "Always"} → ${rule.valid_to || "Open"}`
                                                      : "List default"}
                                                  </td>
                                                </tr>
                                              ))}
                                            </tbody>
                                          </table>
                                        </div>
                                      )}
                                    </div>
                                  </div>
                                </td>
                              </tr>
                            )}
                          </React.Fragment>
                        );
                      })}
                    </tbody>
                  </table>
                </div>
              )}
            </div>
          </>
        )}
      </div>
    </DrawerModal>
  );
}
