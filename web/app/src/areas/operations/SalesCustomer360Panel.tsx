import React, { useEffect, useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  ArrowRight,
  Copy,
  CreditCard,
  Edit3,
  FileText,
  History,
  Mail,
  Phone,
  Plus,
  Save,
  Search,
  Send,
  ShoppingCart,
  Tag,
  Trash2,
  UserPlus,
  Users,
} from "lucide-react";
import { bomcadApi } from "../../api/client";
import { DrawerModal } from "../../components/DrawerModal";
import { RowActionMenu } from "../../components/RowActionMenu";
import { formatEnumLabel, formatStatusLabel } from "../../lib/enumLabels";
import { formatMoney, parseDecimal } from "../../lib/format";
import { useCapabilities } from "../../state/AppStateContext";
import { CUSTOMER_TIER_OPTIONS } from "../../types/domain";
import type {
  CustomerContactRecord,
  CustomerRecord,
  InspectedRecord,
  PostalAddress,
} from "../../types/domain";
import type { ExtendedCustomerRecord } from "./SalesOrderModal";

export interface SalesCustomer360PanelProps {
  tenant: string;
  company: string;
  isLiveServerConnected: boolean;
  customers: Array<{ id: string; version: number; data: ExtendedCustomerRecord }>;
  focusCustomerId?: string | null;
  onFocusConsumed?: () => void;
  onOpenOrder: (orderId: string) => void;
  onOpenQuote: (quoteId: string) => void;
  onCreateOrderForCustomer: (customerId: string) => void;
  onOpenPriceLists: () => void;
  onOpenBooksReceivables: () => void;
  onRequestFinanceRelease?: (customerId: string, customerName: string) => void;
  onInspect: (rec: InspectedRecord) => void;
  onToast: (toast: { tone: "ok" | "warn" | "error" | "info"; title: string; detail?: string }) => void;
  onError: (context: string, err: unknown) => void;
}

interface DraftAddress {
  street: string;
  street2: string;
  city: string;
  state: string;
  postal_code: string;
  country_iso2: string;
}

interface DraftContact {
  key: string;
  id: string;
  name: string;
  role: string;
  email: string;
  phone: string;
  is_primary: boolean;
}

function toDraftAddr(addr?: PostalAddress | null): DraftAddress {
  return {
    street: addr?.street ?? "",
    street2: addr?.street2 ?? "",
    city: addr?.city ?? "",
    state: addr?.state ?? "",
    postal_code: addr?.postal_code ?? "",
    country_iso2: addr?.country_iso2 ?? "US",
  };
}

function toAddrOrUndefined(d: DraftAddress): PostalAddress | undefined {
  if (!d.street.trim() && !d.city.trim() && !d.state.trim() && !d.postal_code.trim()) {
    return undefined;
  }
  return {
    street: d.street.trim(),
    street2: d.street2.trim() || undefined,
    city: d.city.trim(),
    state: d.state.trim(),
    postal_code: d.postal_code.trim(),
    country_iso2: d.country_iso2.trim().toUpperCase() || "US",
  };
}

function formatAddr(addr?: PostalAddress | null): string {
  if (!addr) return "";
  return [
    addr.street,
    addr.street2,
    [addr.city, addr.state, addr.postal_code].filter(Boolean).join(", "),
    addr.country_iso2,
  ]
    .map((p) => (p ?? "").trim())
    .filter(Boolean)
    .join(" · ");
}

function formatShortDate(iso: string): string {
  if (!iso) return "—";
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  return d.toLocaleString(undefined, {
    month: "short",
    day: "numeric",
    year: "numeric",
    hour: "numeric",
    minute: "2-digit",
  });
}

function asStr(val: unknown, fallback = "—"): string {
  if (val === null || val === undefined) return fallback;
  if (typeof val === "string") return val.trim() || fallback;
  if (typeof val === "number" || typeof val === "boolean") return String(val);
  return fallback;
}

export function SalesCustomer360Panel({
  tenant,
  company,
  isLiveServerConnected,
  customers,
  focusCustomerId,
  onFocusConsumed,
  onOpenOrder,
  onOpenQuote,
  onCreateOrderForCustomer,
  onOpenPriceLists,
  onOpenBooksReceivables,
  onRequestFinanceRelease,
  onInspect,
  onToast,
  onError,
}: SalesCustomer360PanelProps) {
  const caps = useCapabilities();
  const canEditCustomers =
    caps.can_write_sales || caps.can_manage_credit_and_blocks || caps.is_admin;
  const queryClient = useQueryClient();

  const [search, setSearch] = useState("");
  const [selectedCustomerId, setSelectedCustomerId] = useState<string | null>(
    () => focusCustomerId || customers[0]?.id || null,
  );

  // Customer Add/Edit modal state
  const [editorOpen, setEditorOpen] = useState(false);
  const [editingEntry, setEditingEntry] = useState<{
    id: string;
    version: number;
    data: ExtendedCustomerRecord;
  } | null>(null);
  const [cId, setCId] = useState("");
  const [cCode, setCCode] = useState("");
  const [cName, setCName] = useState("");
  const [cEmail, setCEmail] = useState("");
  const [cPhone, setCPhone] = useState("");
  const [cTerms, setCTerms] = useState("30");
  const [cCreditLimit, setCCreditLimit] = useState("");
  const [cCreditHold, setCCreditHold] = useState(false);
  const [cDeliveryBlock, setCDeliveryBlock] = useState("");
  const [cBillingBlock, setCBillingBlock] = useState("");
  const [cTaxExempt, setCTaxExempt] = useState(false);
  const [cExemptionCert, setCExemptionCert] = useState("");
  const [cTier, setCTier] = useState("");
  const [cPriceListId, setCPriceListId] = useState("");
  const [cBillingAddr, setCBillingAddr] = useState<DraftAddress>(() => toDraftAddr(null));
  const [cShippingAddr, setCShippingAddr] = useState<DraftAddress>(() => toDraftAddr(null));
  const [cContacts, setCContacts] = useState<DraftContact[]>([]);
  const [savingCustomer, setSavingCustomer] = useState(false);

  // Apply external focus (from ⌘K XD03 or Blocker "Edit Customer" action)
  useEffect(() => {
    if (!focusCustomerId) return;
    const match = customers.find(
      (c) =>
        c.id === focusCustomerId ||
        c.data.id === focusCustomerId ||
        c.data.code === focusCustomerId,
    );
    setSelectedCustomerId(match?.id ?? focusCustomerId);
    onFocusConsumed?.();
  }, [focusCustomerId, customers, onFocusConsumed]);

  // Keep a customer selected when list arrives
  useEffect(() => {
    if (customers.length === 0) return;
    if (!selectedCustomerId || !customers.some((c) => c.id === selectedCustomerId)) {
      setSelectedCustomerId(customers[0].id);
    }
  }, [customers, selectedCustomerId]);

  const priceListsQuery = useQuery({
    queryKey: ["sales-price-lists", tenant, company],
    queryFn: () => bomcadApi.listSalesPriceLists(tenant, company),
    enabled: isLiveServerConnected,
    retry: false,
  });

  const customer360Query = useQuery({
    queryKey: ["sales-customer-360", tenant, company, selectedCustomerId],
    queryFn: () => bomcadApi.getCustomer360(tenant, selectedCustomerId!, company),
    enabled: isLiveServerConnected && Boolean(selectedCustomerId),
    retry: false,
  });

  const filteredCustomers = useMemo(() => {
    const q = search.trim().toLowerCase();
    if (!q) return customers;
    return customers.filter((entry) => {
      const c = entry.data;
      return (
        entry.id.toLowerCase().includes(q) ||
        (c.code ?? "").toLowerCase().includes(q) ||
        (c.name ?? "").toLowerCase().includes(q) ||
        (c.email ?? "").toLowerCase().includes(q) ||
        (c.customer_tier ?? "").toLowerCase().includes(q) ||
        (c.price_list_id ?? "").toLowerCase().includes(q)
      );
    });
  }, [customers, search]);

  const selectedEntry = useMemo(
    () => customers.find((c) => c.id === selectedCustomerId) ?? null,
    [customers, selectedCustomerId],
  );

  const c360 = customer360Query.data ?? null;

  // Explicit Properties Inspector trigger (never auto-pops open when browsing tabs!)
  const inspectCustomer360 = () => {
    if (!c360) return;
    const cust = c360.customer;
    const cr = c360.credit;
    onInspect({
      id: cust.id,
      kind: "Customer 360",
      area: "operations",
      title: cust.name,
      subtitle: cust.code ? `Code ${cust.code}` : undefined,
      status: cr.credit_hold
        ? { label: "Credit Hold", tone: "red" }
        : cust.delivery_block || cust.billing_block
          ? { label: "Account Block", tone: "orange" }
          : { label: "In Good Standing", tone: "green" },
      deepLink: `bomcad://${tenant}/operations/sales/customers/${cust.id}`,
      sections: [
        {
          title: "Credit & Exposure",
          items: [
            { label: "Credit Limit", value: cr.limit ? formatMoney(cr.limit) : "No limit", mono: true },
            { label: "Open AR (Invoices)", value: formatMoney(cr.open_ar), mono: true },
            { label: "Open SO Backlog", value: formatMoney(cr.open_so_backlog), mono: true },
            { label: "Total Exposure", value: formatMoney(cr.total_exposure), mono: true },
            {
              label: "Utilization",
              value: cr.utilization_pct != null ? `${String(cr.utilization_pct)}%` : "—",
              mono: true,
              tone:
                cr.utilization_pct != null && parseDecimal(String(cr.utilization_pct)) >= 95
                  ? "red"
                  : "teal",
            },
          ],
        },
        {
          title: "Commercial Profile",
          items: [
            { label: "Customer Tier", value: cust.customer_tier || "Standard" },
            { label: "Price List", value: cust.price_list_id || "Default", mono: true },
            { label: "Payment Terms", value: `Net ${cust.payment_terms_days ?? 30} days` },
            {
              label: "Tax Status",
              value: cust.tax_exempt
                ? `Exempt (${cust.exemption_cert_no || "Missing Cert"})`
                : "Taxable",
            },
            { label: "Contacts", value: String(c360.contacts.length), mono: true },
          ],
        },
      ],
    });
  };

  const openAddCustomer = () => {
    setEditingEntry(null);
    const nextNum = 100 + customers.length + 1;
    setCId(`CUST-${nextNum}`);
    setCCode(`CUST-${nextNum}`);
    setCName("");
    setCEmail("");
    setCPhone("");
    setCTerms("30");
    setCCreditLimit("");
    setCCreditHold(false);
    setCDeliveryBlock("");
    setCBillingBlock("");
    setCTaxExempt(false);
    setCExemptionCert("");
    setCTier("Standard");
    setCPriceListId("");
    setCBillingAddr(toDraftAddr(null));
    setCShippingAddr(toDraftAddr(null));
    setCContacts([
      {
        key: `ct-${Date.now()}`,
        id: "CONT-1",
        name: "",
        role: "Buyer",
        email: "",
        phone: "",
        is_primary: true,
      },
    ]);
    setEditorOpen(true);
  };

  const openEditCustomer = (entry: { id: string; version: number; data: ExtendedCustomerRecord }) => {
    const c = entry.data;
    setEditingEntry(entry);
    setCId(c.id || entry.id);
    setCCode(c.code || c.id || entry.id);
    setCName(c.name || "");
    setCEmail(c.email || "");
    setCPhone(c.phone || "");
    setCTerms(String(c.payment_terms_days ?? 30));
    setCCreditLimit(c.credit_limit ?? "");
    setCCreditHold(Boolean(c.credit_hold));
    setCDeliveryBlock(c.delivery_block ?? "");
    setCBillingBlock(c.billing_block ?? "");
    setCTaxExempt(Boolean(c.tax_exempt));
    setCExemptionCert(c.exemption_cert_no ?? "");
    setCTier(c.customer_tier || "Standard");
    setCPriceListId(c.price_list_id ?? "");
    setCBillingAddr(toDraftAddr(c.billing_address));
    setCShippingAddr(toDraftAddr(c.shipping_address));
    setCContacts(
      (c.contacts ?? []).map((ct, idx) => ({
        key: `edit-ct-${idx}-${ct.id}`,
        id: ct.id || `CONT-${idx + 1}`,
        name: ct.name || "",
        role: ct.role || "",
        email: ct.email || "",
        phone: ct.phone || "",
        is_primary: Boolean(ct.is_primary),
      })),
    );
    setEditorOpen(true);
  };

  const handleSaveCustomer = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!isLiveServerConnected) return;
    if (!cId.trim() || !cName.trim()) {
      onToast({ tone: "error", title: "Customer ID and Name are required." });
      return;
    }

    const validContacts: CustomerContactRecord[] = cContacts
      .filter((ct) => ct.name.trim() || ct.email.trim() || ct.phone.trim())
      .map((ct, idx) => ({
        id: ct.id.trim() || `CONT-${idx + 1}`,
        name: ct.name.trim() || ct.email.trim() || `Contact ${idx + 1}`,
        role: ct.role.trim() || undefined,
        email: ct.email.trim() || undefined,
        phone: ct.phone.trim() || undefined,
        is_primary: ct.is_primary,
      }));

    const payload: CustomerRecord = {
      ...(editingEntry?.data ?? {}),
      id: cId.trim(),
      company,
      code: cCode.trim() || cId.trim(),
      name: cName.trim(),
      email: cEmail.trim() || undefined,
      phone: cPhone.trim() || undefined,
      payment_terms_days: Math.max(0, Math.min(365, Math.round(parseDecimal(cTerms) || 30))),
      credit_limit: caps.can_manage_credit_and_blocks
        ? cCreditLimit.trim()
          ? parseDecimal(cCreditLimit).toFixed(2)
          : undefined
        : editingEntry?.data.credit_limit,
      credit_hold: caps.can_manage_credit_and_blocks
        ? cCreditHold
        : Boolean(editingEntry?.data.credit_hold),
      delivery_block: caps.can_manage_credit_and_blocks
        ? cDeliveryBlock.trim()
          ? cDeliveryBlock.trim()
          : null
        : editingEntry?.data.delivery_block ?? null,
      billing_block: caps.can_manage_credit_and_blocks
        ? cBillingBlock.trim()
          ? cBillingBlock.trim()
          : null
        : editingEntry?.data.billing_block ?? null,
      tax_exempt: cTaxExempt,
      exemption_cert_no: cExemptionCert.trim() || undefined,
      customer_tier: cTier.trim() ? cTier.trim() : null,
      price_list_id: cPriceListId.trim() ? cPriceListId.trim() : null,
      billing_address: toAddrOrUndefined(cBillingAddr),
      shipping_address: toAddrOrUndefined(cShippingAddr),
      contacts: validContacts,
    };

    setSavingCustomer(true);
    try {
      if (editingEntry) {
        await bomcadApi.updateMaster(
          tenant,
          "customers",
          editingEntry.id,
          editingEntry.version,
          payload as unknown as Record<string, unknown>,
        );
      } else {
        await bomcadApi.createMaster(
          tenant,
          "customers",
          payload as unknown as Record<string, unknown>,
        );
      }
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["master-customers-cpq", tenant] }),
        queryClient.invalidateQueries({ queryKey: ["sales-customer-360", tenant] }),
        queryClient.invalidateQueries({ queryKey: ["sales-orders-readiness", tenant] }),
        queryClient.invalidateQueries({ queryKey: ["sales-order-diagnostics", tenant] }),
      ]);
      setSelectedCustomerId(payload.id);
      setEditorOpen(false);
      onToast({
        tone: "ok",
        title: editingEntry ? `Updated Customer ${payload.name}` : `Created Customer ${payload.name}`,
        detail: `${validContacts.length} contact(s) saved.`,
      });
    } catch (err) {
      onError(editingEntry ? `Save customer ${payload.id}` : "Create customer", err);
    } finally {
      setSavingCustomer(false);
    }
  };

  const utilPct = c360?.credit?.utilization_pct != null
    ? Math.max(0, parseDecimal(String(c360.credit.utilization_pct)))
    : null;
  const utilColor =
    c360?.credit?.credit_hold || (utilPct !== null && utilPct >= 95)
      ? "var(--status-red)"
      : utilPct !== null && utilPct >= 75
        ? "var(--status-orange)"
        : "var(--status-green)";

  return (
    <div
      data-testid="sales-customers-panel"
      style={{ display: "flex", flexDirection: "column", gap: "var(--gap-md)" }}
    >
      {/* Customer Directory Table */}
      <div className="card">
        <div className="frontline-table-toolbar">
          <div style={{ position: "relative", flex: "1 1 240px", maxWidth: 360 }}>
            <Search
              size={13}
              style={{
                position: "absolute",
                left: 9,
                top: "50%",
                transform: "translateY(-50%)",
                color: "var(--text-muted)",
                pointerEvents: "none",
              }}
            />
            <input
              className="input"
              style={{ paddingLeft: 28 }}
              value={search}
              onChange={(e) => setSearch(e.target.value)}
              placeholder="Search customer name, code, tier, or price list…"
              aria-label="Search customers"
            />
          </div>

          <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
            <button
              type="button"
              className="btn"
              data-testid="customers-open-price-lists-btn"
              onClick={onOpenPriceLists}
            >
              <Tag size={13} />
              <span>Price Lists (VK11)</span>
            </button>
            <button
              type="button"
              className="btn btn-primary"
              data-testid="customers-add-btn"
              disabled={!isLiveServerConnected || !canEditCustomers}
              title={!canEditCustomers ? "Read-only role cannot add customers" : undefined}
              onClick={openAddCustomer}
            >
              <UserPlus size={13} />
              <span>Add Customer</span>
            </button>
          </div>
        </div>

        {!isLiveServerConnected ? (
          <div className="card-body" style={{ fontSize: "var(--text-sm)", color: "var(--text-muted)" }}>
            Connect to your live workspace to view Customer 360 profiles, credit utilization, and contacts.
          </div>
        ) : filteredCustomers.length === 0 ? (
          <div className="card-body" style={{ fontSize: "var(--text-sm)", color: "var(--text-muted)" }}>
            No customers match your search.
          </div>
        ) : (
          <div className="table-wrap">
            <table className="data-table" data-testid="customers-directory-table">
              <thead>
                <tr>
                  <th>Customer</th>
                  <th>Tier / Price List</th>
                  <th className="align-right">Credit Limit</th>
                  <th>Terms</th>
                  <th>Account Status</th>
                  <th className="align-right">Actions</th>
                </tr>
              </thead>
              <tbody>
                {filteredCustomers.map((entry) => {
                  const c = entry.data;
                  const isSel = entry.id === selectedCustomerId;
                  return (
                    <tr
                      key={entry.id}
                      className={isSel ? "selected" : undefined}
                      data-testid={`customer-row-${entry.id}`}
                      onClick={() => setSelectedCustomerId(entry.id)}
                    >
                      <td>
                        <div className="cell-focal">{c.name}</div>
                        <div className="mono cell-muted" style={{ fontSize: "11.5px" }}>
                          {c.code || entry.id}
                          {c.email ? ` · ${c.email}` : ""}
                        </div>
                      </td>
                      <td>
                        <div style={{ display: "flex", gap: 4, flexWrap: "wrap" }}>
                          {c.customer_tier && (
                            <span className="badge badge-teal">{c.customer_tier}</span>
                          )}
                          {c.price_list_id && (
                            <span className="badge badge-neutral mono">{c.price_list_id}</span>
                          )}
                          {!c.customer_tier && !c.price_list_id && (
                            <span className="cell-muted">Standard</span>
                          )}
                        </div>
                      </td>
                      <td className="r num money">
                        {c.credit_limit ? formatMoney(c.credit_limit) : "—"}
                      </td>
                      <td className="mono cell-muted" style={{ fontSize: "12px" }}>
                        Net {c.payment_terms_days ?? 30}d
                      </td>
                      <td>
                        {c.credit_hold ? (
                          <span className="status-signal err">
                            <span className="dot" />
                            <span>Credit hold</span>
                          </span>
                        ) : c.delivery_block || c.billing_block ? (
                          <span className="status-signal warn">
                            <span className="dot" />
                            <span>
                              {c.delivery_block ? "Delivery block" : "Billing block"}
                            </span>
                          </span>
                        ) : c.tax_exempt && !c.exemption_cert_no ? (
                          <span className="status-signal err">
                            <span className="dot" />
                            <span>Missing tax cert</span>
                          </span>
                        ) : (
                          <span className="status-signal ok">
                            <span className="dot" />
                            <span>Active</span>
                          </span>
                        )}
                      </td>
                      <td className="r">
                        <RowActionMenu
                          primary={
                            canEditCustomers
                              ? {
                                  label: "Edit",
                                  onClick: () => openEditCustomer(entry),
                                  testId: `customer-edit-btn-${entry.id}`,
                                }
                              : {
                                  label: "View",
                                  onClick: () => setSelectedCustomerId(entry.id),
                                }
                          }
                          overflow={[
                            ...(caps.can_write_sales
                              ? [
                                  {
                                    label: "New Sales Order",
                                    onClick: () => onCreateOrderForCustomer(entry.id),
                                  },
                                ]
                              : []),
                            {
                              label: "Open AR (FBL5N)",
                              onClick: onOpenBooksReceivables,
                            },
                            ...(!caps.can_manage_credit_and_blocks &&
                            (c.credit_hold || c.delivery_block || c.billing_block)
                              ? [
                                  {
                                    label: "Request Finance Release",
                                    dividerBefore: true,
                                    onClick: () => {
                                      if (onRequestFinanceRelease) {
                                        onRequestFinanceRelease(entry.id, c.name);
                                      } else {
                                        onToast({
                                          tone: "info",
                                          title: `Finance release requested for ${c.name}`,
                                          detail:
                                            "Open any blocked order for this customer and submit Request Finance Release.",
                                        });
                                      }
                                    },
                                  },
                                ]
                              : []),
                          ]}
                          menuLabel={`Actions for ${c.name}`}
                        />
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
        )}
      </div>

      {/* Customer 360 Detail Panel */}
      {isLiveServerConnected && selectedCustomerId && (
        <div className="card" data-testid="customer-360-detail">
          <div className="card-header">
            <div>
              <h2 className="card-title">
                <Users size={15} />
                <span>{c360?.customer.name ?? selectedEntry?.data.name ?? selectedCustomerId}</span>
                {c360?.customer.customer_tier && (
                  <span className="badge badge-teal">{c360.customer.customer_tier}</span>
                )}
                {c360?.credit.credit_hold && (
                  <span className="badge badge-red">Credit Hold</span>
                )}
              </h2>
              <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)", marginTop: 2 }}>
                ID <span className="mono">{selectedCustomerId}</span>
                {c360?.customer.price_list_id ? ` · Price List ${c360.customer.price_list_id}` : ""}
                {c360?.customer.tax_exempt
                  ? ` · Tax Exempt (${c360.customer.exemption_cert_no || "Certificate missing"})`
                  : ""}
              </div>
            </div>
            <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
              {c360 && (
                <button
                  type="button"
                  className="btn"
                  onClick={inspectCustomer360}
                >
                  <span>Inspect</span>
                </button>
              )}
              {selectedEntry && canEditCustomers && (
                <button
                  type="button"
                  className="btn"
                  data-testid="customer-360-edit-btn"
                  onClick={() => openEditCustomer(selectedEntry)}
                >
                  <Edit3 size={13} />
                  <span>Edit Account</span>
                </button>
              )}
              {!caps.can_manage_credit_and_blocks &&
                (c360?.credit.credit_hold ||
                  c360?.customer.delivery_block ||
                  c360?.customer.billing_block) && (
                  <button
                    type="button"
                    className="btn"
                    data-testid="customer-360-request-release-btn"
                    onClick={() => {
                      const custName =
                        c360?.customer.name ?? selectedEntry?.data.name ?? selectedCustomerId;
                      if (onRequestFinanceRelease) {
                        onRequestFinanceRelease(selectedCustomerId, custName);
                      } else {
                        onToast({
                          tone: "info",
                          title: `Finance release requested for ${custName}`,
                          detail: "Routed to Finance queue for credit and account hold review.",
                        });
                      }
                    }}
                  >
                    <Send size={13} />
                    <span>Request Finance Release</span>
                  </button>
                )}
              <button
                type="button"
                className="btn"
                onClick={onOpenBooksReceivables}
              >
                <CreditCard size={13} />
                <span>Open AR (FBL5N)</span>
              </button>
              {caps.can_write_sales && (
                <button
                  type="button"
                  className="btn btn-primary"
                  onClick={() => onCreateOrderForCustomer(selectedCustomerId)}
                >
                  <ShoppingCart size={13} />
                  <span>New Order</span>
                </button>
              )}
            </div>
          </div>

          {customer360Query.isLoading ? (
            <div className="card-body" style={{ fontSize: "var(--text-sm)", color: "var(--text-muted)" }}>
              Loading Customer 360 profile, credit utilization, open invoices, and audit history…
            </div>
          ) : !c360 ? (
            <div className="card-body" style={{ fontSize: "var(--text-sm)", color: "var(--text-muted)" }}>
              Select a customer above to inspect their complete 360° commercial account.
            </div>
          ) : (
            <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: "var(--gap-md)" }}>
              {/* Credit Utilization & Contacts */}
              <div className="grid-2">
                <div className="card" data-testid="customer-360-credit-card">
                  <div className="card-header">
                    <h3 className="card-title" style={{ fontSize: "var(--text-sm)" }}>
                      <CreditCard size={13} />
                      <span>Credit Utilization</span>
                    </h3>
                    <span className="badge badge-neutral mono">
                      {utilPct !== null ? `${utilPct.toFixed(1)}% used` : "Unlimited"}
                    </span>
                  </div>
                  <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 10 }}>
                    <div>
                      <div
                        style={{
                          height: 10,
                          borderRadius: 999,
                          background: "var(--bg-panel)",
                          border: "1px solid var(--border-hairline)",
                          overflow: "hidden",
                        }}
                      >
                        <div
                          style={{
                            height: "100%",
                            width: `${Math.min(100, utilPct ?? 0)}%`,
                            background: utilColor,
                            transition: "width 180ms ease",
                          }}
                        />
                      </div>
                      <div
                        style={{
                          display: "flex",
                          justifyContent: "space-between",
                          fontSize: "var(--text-xs)",
                          color: "var(--text-secondary)",
                          marginTop: 5,
                        }}
                      >
                        <span className="mono">
                          Total Exposure: <strong>{formatMoney(c360.credit.total_exposure)}</strong>
                        </span>
                        <span className="mono">
                          Limit: <strong>{c360.credit.limit ? formatMoney(c360.credit.limit) : "No limit"}</strong>
                        </span>
                      </div>
                    </div>

                    <div style={{ display: "grid", gridTemplateColumns: "repeat(3, minmax(0, 1fr))", gap: 8 }}>
                      <div
                        style={{
                          padding: "8px 10px",
                          borderRadius: "var(--radius-sm)",
                          border: "1px solid var(--border-hairline)",
                          background: "var(--bg-panel)",
                        }}
                      >
                        <div className="kpi-label">Open AR</div>
                        <div className="mono money" style={{ fontWeight: 700, marginTop: 2 }}>
                          {formatMoney(c360.credit.open_ar)}
                        </div>
                      </div>
                      <div
                        style={{
                          padding: "8px 10px",
                          borderRadius: "var(--radius-sm)",
                          border: "1px solid var(--border-hairline)",
                          background: "var(--bg-panel)",
                        }}
                      >
                        <div className="kpi-label">Open SO Backlog</div>
                        <div className="mono money" style={{ fontWeight: 700, marginTop: 2 }}>
                          {formatMoney(c360.credit.open_so_backlog)}
                        </div>
                      </div>
                      <div
                        style={{
                          padding: "8px 10px",
                          borderRadius: "var(--radius-sm)",
                          border: "1px solid var(--border-hairline)",
                          background: "var(--bg-panel)",
                        }}
                      >
                        <div className="kpi-label">Available Credit</div>
                        <div
                          className="mono money"
                          style={{
                            fontWeight: 700,
                            marginTop: 2,
                            color:
                              c360.credit.available_credit &&
                              parseDecimal(c360.credit.available_credit) < 0
                                ? "var(--status-red)"
                                : "var(--status-green)",
                          }}
                        >
                          {c360.credit.available_credit
                            ? formatMoney(c360.credit.available_credit)
                            : "Unlimited"}
                        </div>
                      </div>
                    </div>

                    <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                      <div>
                        <strong>Bill-To:</strong> {formatAddr(c360.customer.billing_address) || "Not on file"}
                      </div>
                      <div>
                        <strong>Ship-To:</strong> {formatAddr(c360.customer.shipping_address) || "Not on file"}
                      </div>
                    </div>
                  </div>
                </div>

                {/* Multi-Contacts Directory */}
                <div className="card" data-testid="customer-360-contacts-card">
                  <div className="card-header">
                    <h3 className="card-title" style={{ fontSize: "var(--text-sm)" }}>
                      <Users size={13} />
                      <span>Account Contacts</span>
                    </h3>
                    <span className="badge badge-teal mono">{c360.contacts.length}</span>
                  </div>
                  <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 8 }}>
                    {c360.contacts.length === 0 ? (
                      <div style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                        No contacts listed yet. Click Edit Account above to add buyers, AP, or receiving contacts.
                      </div>
                    ) : (
                      c360.contacts.map((ct) => (
                        <div
                          key={ct.id}
                          style={{
                            padding: "8px 10px",
                            borderRadius: "var(--radius-sm)",
                            border: "1px solid var(--border-hairline)",
                            background: "var(--bg-panel)",
                          }}
                        >
                          <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                            <span style={{ fontWeight: 650 }}>{ct.name}</span>
                            {ct.role && <span className="badge badge-neutral">{ct.role}</span>}
                            {ct.is_primary && <span className="badge badge-teal">Primary</span>}
                          </div>
                          <div
                            style={{
                              display: "flex",
                              gap: 12,
                              flexWrap: "wrap",
                              fontSize: "var(--text-xs)",
                              color: "var(--text-secondary)",
                              marginTop: 4,
                            }}
                          >
                            {ct.email && (
                              <span>
                                <Mail size={11} style={{ verticalAlign: "-2px", marginRight: 4 }} />
                                {ct.email}
                              </span>
                            )}
                            {ct.phone && (
                              <span>
                                <Phone size={11} style={{ verticalAlign: "-2px", marginRight: 4 }} />
                                {ct.phone}
                              </span>
                            )}
                          </div>
                        </div>
                      ))
                    )}
                  </div>
                </div>
              </div>

              {/* Sales Order History + Open Quotes */}
              <div className="grid-2">
                <div className="card">
                  <div className="card-header">
                    <h3 className="card-title" style={{ fontSize: "var(--text-sm)" }}>
                      <ShoppingCart size={13} />
                      <span>Sales Order History</span>
                    </h3>
                    <span className="badge badge-neutral mono">{c360.orders.length}</span>
                  </div>
                  {c360.orders.length === 0 ? (
                    <div className="card-body" style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                      No sales orders on file for this customer.
                    </div>
                  ) : (
                    <div className="table-wrap">
                      <table className="data-table">
                        <thead>
                          <tr>
                            <th>Order #</th>
                            <th>Date</th>
                            <th className="align-right">Total</th>
                            <th>Status</th>
                            <th />
                          </tr>
                        </thead>
                        <tbody>
                          {c360.orders.slice(0, 12).map((o) => {
                            const tot = (o.lines ?? []).reduce(
                              (sum, l) => sum + parseDecimal(l.qty_ordered) * parseDecimal(l.unit_price),
                              0,
                            );
                            return (
                              <tr key={o.id} onClick={() => onOpenOrder(o.id)}>
                                <td className="mono" style={{ fontWeight: 650 }}>
                                  {o.id}
                                </td>
                                <td className="mono date-cell">{o.order_date}</td>
                                <td className="align-right money">{formatMoney(tot, o.currency)}</td>
                                <td>
                                  <span className="status-signal neutral">
                                    <span className="dot" />
                                    <span>{formatStatusLabel(o.status ?? "confirmed")}</span>
                                  </span>
                                </td>
                                <td className="align-right">
                                  <ArrowRight size={12} />
                                </td>
                              </tr>
                            );
                          })}
                        </tbody>
                      </table>
                    </div>
                  )}
                </div>

                <div className="card">
                  <div className="card-header">
                    <h3 className="card-title" style={{ fontSize: "var(--text-sm)" }}>
                      <FileText size={13} />
                      <span>Open Quotes</span>
                    </h3>
                    <span className="badge badge-neutral mono">{c360.quotes.length}</span>
                  </div>
                  {c360.quotes.length === 0 ? (
                    <div className="card-body" style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                      No quotes saved for this customer.
                    </div>
                  ) : (
                    <div className="table-wrap">
                      <table className="data-table">
                        <thead>
                          <tr>
                            <th>Quote #</th>
                            <th>Title</th>
                            <th>Date</th>
                            <th>Status</th>
                          </tr>
                        </thead>
                        <tbody>
                          {c360.quotes.slice(0, 10).map((q) => (
                            <tr key={q.id} onClick={() => onOpenQuote(q.id)}>
                              <td className="mono" style={{ fontWeight: 650 }}>
                                {q.id}
                              </td>
                              <td>{q.title}</td>
                              <td className="mono date-cell">{q.quote_date}</td>
                              <td>
                                <span className="status-signal neutral">
                                  <span className="dot" />
                                  <span>{formatStatusLabel(q.status ?? "draft")}</span>
                                </span>
                              </td>
                            </tr>
                          ))}
                        </tbody>
                      </table>
                    </div>
                  )}
                </div>
              </div>

              {/* Open Invoices (FBL5N) + Credit Audit Trail (CDPOS) */}
              <div className="grid-2">
                <div className="card" data-testid="customer-360-open-invoices">
                  <div className="card-header">
                    <h3 className="card-title" style={{ fontSize: "var(--text-sm)" }}>
                      <CreditCard size={13} />
                      <span>Open Invoices (FBL5N)</span>
                    </h3>
                    <span className="badge badge-orange mono">{c360.open_invoices.length} open</span>
                  </div>
                  {c360.open_invoices.length === 0 ? (
                    <div className="card-body" style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                      Zero open receivables — all customer invoices are paid.
                    </div>
                  ) : (
                    <div className="table-wrap">
                      <table className="data-table">
                        <thead>
                          <tr>
                            <th>Invoice #</th>
                            <th>Due Date</th>
                            <th className="align-right">Open Balance</th>
                            <th>Aging</th>
                          </tr>
                        </thead>
                        <tbody>
                          {c360.open_invoices.map((inv, idx) => {
                            const pastDue = Number(inv.days_past_due ?? 0);
                            return (
                              <tr key={asStr(inv.invoice_id, String(idx))} style={{ cursor: "default" }}>
                                <td className="mono" style={{ fontWeight: 650 }}>
                                  {asStr(inv.invoice_id)}
                                </td>
                                <td className="mono date-cell">{asStr(inv.due_date ?? inv.date)}</td>
                                <td className="align-right money" style={{ fontWeight: 650 }}>
                                  {formatMoney(asStr(inv.open_amount, "0"), asStr(inv.currency, "USD"))}
                                </td>
                                <td>
                                  <span className={`badge ${pastDue > 0 ? "badge-red" : "badge-green"}`}>
                                    {pastDue > 0 ? `${pastDue}d overdue` : "Current"}
                                  </span>
                                </td>
                              </tr>
                            );
                          })}
                        </tbody>
                      </table>
                    </div>
                  )}
                </div>

                <div className="card" data-testid="customer-360-audit-trail">
                  <div className="card-header">
                    <h3 className="card-title" style={{ fontSize: "var(--text-sm)" }}>
                      <History size={13} />
                      <span>Credit &amp; Block Audit Trail (CDPOS)</span>
                    </h3>
                    <span className="badge badge-neutral mono">{c360.credit_history.length} events</span>
                  </div>
                  {c360.credit_history.length === 0 ? (
                    <div className="card-body" style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                      No credit release, hold, or invoice events recorded yet.
                    </div>
                  ) : (
                    <div
                      className="card-body"
                      style={{ display: "flex", flexDirection: "column", gap: 6, maxHeight: 240, overflowY: "auto" }}
                    >
                      {c360.credit_history.map((ev, idx) => (
                        <div
                          key={asStr(ev.event_id, String(idx))}
                          style={{
                            padding: "6px 8px",
                            borderRadius: "var(--radius-sm)",
                            border: "1px solid var(--border-hairline)",
                            background: "var(--bg-panel)",
                            fontSize: "var(--text-xs)",
                          }}
                        >
                          <div style={{ display: "flex", justifyContent: "space-between", gap: 6 }}>
                            <strong className="mono">{asStr(ev.aggregate_id)}</strong>
                            <span className="date-cell" style={{ color: "var(--text-muted)" }}>
                              {formatShortDate(asStr(ev.occurred_at, ""))}
                            </span>
                          </div>
                          <div style={{ marginTop: 2 }}>{asStr(ev.summary)}</div>
                          <div style={{ color: "var(--text-muted)", marginTop: 2 }}>
                            {asStr(ev.actor_id)} · {formatEnumLabel(asStr(ev.event_type, ""))}
                          </div>
                        </div>
                      ))}
                    </div>
                  )}
                </div>
              </div>
            </div>
          )}
        </div>
      )}

      {/* Full B2B Add / Edit Customer Modal (Zero Advanced JSON!) */}
      <DrawerModal
        open={editorOpen}
        onClose={() => setEditorOpen(false)}
        variant="modal"
        width="xl"
        testId="customer-editor-modal"
        title={editingEntry ? `Edit Customer — ${editingEntry.data.name}` : "Add New Customer"}
        subtitle="Maintain credit limits, holds, tax exemption certificates, price lists, addresses, and account contacts."
        footer={
          <div style={{ display: "flex", justifyContent: "flex-end", gap: 8 }}>
            <button type="button" className="btn" onClick={() => setEditorOpen(false)}>
              Cancel
            </button>
            <button
              type="submit"
              form="customer-editor-form"
              className="btn btn-primary"
              data-testid="customer-editor-save-btn"
              disabled={savingCustomer}
            >
              <Save size={13} />
              <span>{savingCustomer ? "Saving…" : editingEntry ? "Save Customer" : "Create Customer"}</span>
            </button>
          </div>
        }
      >
        <form
          id="customer-editor-form"
          onSubmit={(e) => void handleSaveCustomer(e)}
          style={{ display: "flex", flexDirection: "column", gap: "var(--gap-md)" }}
        >
          <div className="form-grid">
            <div className="field">
              <label htmlFor="cust-ed-id">Customer ID</label>
              <input
                id="cust-ed-id"
                data-testid="customer-editor-id"
                className="input mono"
                value={cId}
                readOnly={Boolean(editingEntry)}
                onChange={(e) => setCId(e.target.value)}
                required
              />
            </div>
            <div className="field">
              <label htmlFor="cust-ed-code">Account Code</label>
              <input
                id="cust-ed-code"
                className="input mono"
                value={cCode}
                onChange={(e) => setCCode(e.target.value)}
              />
            </div>
            <div className="field">
              <label htmlFor="cust-ed-name">Company / Legal Name</label>
              <input
                id="cust-ed-name"
                data-testid="customer-editor-name"
                className="input"
                value={cName}
                onChange={(e) => setCName(e.target.value)}
                required
              />
            </div>
            <div className="field">
              <label htmlFor="cust-ed-email">Primary Email</label>
              <input
                id="cust-ed-email"
                type="email"
                className="input"
                value={cEmail}
                onChange={(e) => setCEmail(e.target.value)}
              />
            </div>
            <div className="field">
              <label htmlFor="cust-ed-phone">Phone</label>
              <input
                id="cust-ed-phone"
                className="input"
                value={cPhone}
                onChange={(e) => setCPhone(e.target.value)}
              />
            </div>
            <div className="field">
              <label htmlFor="cust-ed-terms">Payment Terms (Days)</label>
              <input
                id="cust-ed-terms"
                type="number"
                min={0}
                max={365}
                className="input mono num"
                value={cTerms}
                onChange={(e) => setCTerms(e.target.value)}
              />
            </div>
            <div className="field">
              <label htmlFor="cust-ed-tier">Customer Tier</label>
              <select
                id="cust-ed-tier"
                data-testid="customer-editor-tier"
                className="select"
                value={cTier || "Standard"}
                onChange={(e) => setCTier(e.target.value)}
              >
                {CUSTOMER_TIER_OPTIONS.map((opt) => (
                  <option key={opt.value} value={opt.value}>
                    {opt.label}
                  </option>
                ))}
                {cTier && !CUSTOMER_TIER_OPTIONS.some((opt) => opt.value === cTier) && (
                  <option value={cTier}>{cTier}</option>
                )}
              </select>
            </div>
            <div className="field">
              <label htmlFor="cust-ed-pl">Assigned Price List</label>
              <select
                id="cust-ed-pl"
                data-testid="customer-editor-price-list"
                className="select"
                value={cPriceListId}
                onChange={(e) => setCPriceListId(e.target.value)}
              >
                <option value="">Default pricing</option>
                {(priceListsQuery.data?.price_lists ?? []).map((pl) => (
                  <option key={pl.id} value={pl.id}>
                    {pl.name} ({pl.id})
                  </option>
                ))}
                {cPriceListId &&
                  !(priceListsQuery.data?.price_lists ?? []).some((pl) => pl.id === cPriceListId) && (
                    <option value={cPriceListId}>{cPriceListId}</option>
                  )}
              </select>
            </div>
          </div>

          {/* Credit, Holds & Tax Exemption — Credit/Hold inputs strictly gated by can_manage_credit_and_blocks */}
          <div className="card">
            <div className="card-header">
              <h3 className="card-title" style={{ fontSize: "var(--text-sm)" }}>
                <CreditCard size={13} />
                <span>Credit, Account Holds &amp; Tax Exemption</span>
              </h3>
              {!caps.can_manage_credit_and_blocks && (
                <span className="cell-muted" style={{ fontSize: "11.5px" }}>
                  Credit &amp; holds managed by Finance
                </span>
              )}
            </div>
            <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 12 }}>
              {caps.can_manage_credit_and_blocks ? (
                <div className="form-grid">
                  <div className="field">
                    <label htmlFor="cust-ed-limit">Credit Limit</label>
                    <input
                      id="cust-ed-limit"
                      data-testid="customer-editor-credit-limit"
                      type="number"
                      step="0.01"
                      min={0}
                      className="input mono num"
                      value={cCreditLimit}
                      onChange={(e) => setCCreditLimit(e.target.value)}
                      placeholder="Leave blank for no credit limit"
                    />
                  </div>
                  <div className="field">
                    <label htmlFor="cust-ed-del-block">Account Delivery Block</label>
                    <input
                      id="cust-ed-del-block"
                      data-testid="customer-editor-delivery-block"
                      className="input"
                      value={cDeliveryBlock}
                      onChange={(e) => setCDeliveryBlock(e.target.value)}
                      placeholder="None"
                    />
                  </div>
                  <div className="field">
                    <label htmlFor="cust-ed-bill-block">Account Billing Block</label>
                    <input
                      id="cust-ed-bill-block"
                      data-testid="customer-editor-billing-block"
                      className="input"
                      value={cBillingBlock}
                      onChange={(e) => setCBillingBlock(e.target.value)}
                      placeholder="None"
                    />
                  </div>
                  <div className="field">
                    <label style={{ display: "inline-flex", alignItems: "center", gap: 8, paddingTop: 22 }}>
                      <input
                        type="checkbox"
                        data-testid="customer-editor-credit-hold"
                        checked={cCreditHold}
                        onChange={(e) => setCCreditHold(e.target.checked)}
                      />
                      <span>Account on Credit Hold</span>
                    </label>
                  </div>
                </div>
              ) : (
                <div
                  className={`issue-row${cCreditHold || cDeliveryBlock || cBillingBlock ? "" : " warn"}`}
                  data-testid="customer-editor-credit-readonly"
                >
                  <div className="issue-head">
                    <span>
                      Credit Limit: {cCreditLimit ? formatMoney(cCreditLimit) : "No limit"} ·{" "}
                      {cCreditHold ? "On Credit Hold" : "Active"}
                    </span>
                    <span className="issue-tag">Read-Only</span>
                  </div>
                  <div className="issue-desc">
                    Delivery Block: {cDeliveryBlock || "None"} · Billing Block: {cBillingBlock || "None"}
                  </div>
                  {(cCreditHold || cDeliveryBlock || cBillingBlock) && (
                    <div className="issue-acts">
                      <button
                        type="button"
                        className="btn-link"
                        data-testid="customer-request-finance-release-btn"
                        onClick={() => {
                          setEditorOpen(false);
                          if (onRequestFinanceRelease && editingEntry) {
                            onRequestFinanceRelease(editingEntry.id, cName || editingEntry.id);
                          } else {
                            onToast({
                              tone: "info",
                              title: `Finance release requested for ${cName || cId}`,
                              detail:
                                "Credit limits and account holds are released by Finance in Approvals.",
                            });
                          }
                        }}
                      >
                        Request Finance Release →
                      </button>
                    </div>
                  )}
                </div>
              )}

              <div className="form-grid">
                <div className="field">
                  <label htmlFor="cust-ed-cert">Tax Exemption Certificate #</label>
                  <input
                    id="cust-ed-cert"
                    data-testid="customer-editor-exemption-cert"
                    className="input mono"
                    value={cExemptionCert}
                    onChange={(e) => setCExemptionCert(e.target.value)}
                    placeholder="Required if tax-exempt"
                  />
                </div>
                <div className="field">
                  <label style={{ display: "inline-flex", alignItems: "center", gap: 8, paddingTop: 22 }}>
                    <input
                      type="checkbox"
                      data-testid="customer-editor-tax-exempt"
                      checked={cTaxExempt}
                      onChange={(e) => setCTaxExempt(e.target.checked)}
                    />
                    <span>Tax Exempt Customer</span>
                  </label>
                </div>
              </div>
            </div>
          </div>

          {/* Addresses */}
          <div className="grid-2">
            <div className="card">
              <div className="card-header">
                <span className="card-title" style={{ fontSize: "var(--text-sm)" }}>
                  Billing Address
                </span>
              </div>
              <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                <input
                  className="input"
                  value={cBillingAddr.street}
                  onChange={(e) => setCBillingAddr((p) => ({ ...p, street: e.target.value }))}
                  placeholder="Street"
                />
                <div style={{ display: "grid", gridTemplateColumns: "1fr 68px 88px 58px", gap: 6 }}>
                  <input
                    className="input"
                    value={cBillingAddr.city}
                    onChange={(e) => setCBillingAddr((p) => ({ ...p, city: e.target.value }))}
                    placeholder="City"
                  />
                  <input
                    className="input mono"
                    value={cBillingAddr.state}
                    onChange={(e) => setCBillingAddr((p) => ({ ...p, state: e.target.value }))}
                    placeholder="State"
                  />
                  <input
                    className="input mono"
                    value={cBillingAddr.postal_code}
                    onChange={(e) => setCBillingAddr((p) => ({ ...p, postal_code: e.target.value }))}
                    placeholder="Postal"
                  />
                  <input
                    className="input mono"
                    value={cBillingAddr.country_iso2}
                    onChange={(e) => setCBillingAddr((p) => ({ ...p, country_iso2: e.target.value }))}
                    placeholder="US"
                  />
                </div>
              </div>
            </div>

            <div className="card">
              <div className="card-header">
                <span className="card-title" style={{ fontSize: "var(--text-sm)" }}>
                  Shipping Address
                </span>
                <button
                  type="button"
                  className="btn btn-ghost"
                  style={{ fontSize: "var(--text-xs)", padding: "2px 6px" }}
                  onClick={() => setCShippingAddr({ ...cBillingAddr })}
                >
                  <Copy size={11} />
                  <span>Copy Bill-To</span>
                </button>
              </div>
              <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                <input
                  className="input"
                  value={cShippingAddr.street}
                  onChange={(e) => setCShippingAddr((p) => ({ ...p, street: e.target.value }))}
                  placeholder="Street"
                />
                <div style={{ display: "grid", gridTemplateColumns: "1fr 68px 88px 58px", gap: 6 }}>
                  <input
                    className="input"
                    value={cShippingAddr.city}
                    onChange={(e) => setCShippingAddr((p) => ({ ...p, city: e.target.value }))}
                    placeholder="City"
                  />
                  <input
                    className="input mono"
                    value={cShippingAddr.state}
                    onChange={(e) => setCShippingAddr((p) => ({ ...p, state: e.target.value }))}
                    placeholder="State"
                  />
                  <input
                    className="input mono"
                    value={cShippingAddr.postal_code}
                    onChange={(e) => setCShippingAddr((p) => ({ ...p, postal_code: e.target.value }))}
                    placeholder="Postal"
                  />
                  <input
                    className="input mono"
                    value={cShippingAddr.country_iso2}
                    onChange={(e) => setCShippingAddr((p) => ({ ...p, country_iso2: e.target.value }))}
                    placeholder="US"
                  />
                </div>
              </div>
            </div>
          </div>

          {/* Multi-Contacts Editor */}
          <div className="card">
            <div className="card-header">
              <h3 className="card-title" style={{ fontSize: "var(--text-sm)" }}>
                <Users size={13} />
                <span>Contacts ({cContacts.length})</span>
              </h3>
              <button
                type="button"
                className="btn"
                data-testid="customer-editor-add-contact-btn"
                style={{ fontSize: "var(--text-xs)", padding: "2px 8px" }}
                onClick={() =>
                  setCContacts((prev) => [
                    ...prev,
                    {
                      key: `ct-${Date.now()}-${prev.length}`,
                      id: `CONT-${prev.length + 1}`,
                      name: "",
                      role: "",
                      email: "",
                      phone: "",
                      is_primary: prev.length === 0,
                    },
                  ])
                }
              >
                <Plus size={11} />
                <span>Add Contact</span>
              </button>
            </div>
            <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 8 }}>
              {cContacts.length === 0 ? (
                <div style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                  Click Add Contact to store buyer, engineering, receiving, or AP contacts.
                </div>
              ) : (
                cContacts.map((ct) => (
                  <div
                    key={ct.key}
                    style={{
                      display: "grid",
                      gridTemplateColumns: "1.2fr 0.9fr 1.3fr 1fr auto 34px",
                      gap: 6,
                      alignItems: "center",
                    }}
                  >
                    <input
                      className="input"
                      value={ct.name}
                      onChange={(e) =>
                        setCContacts((prev) =>
                          prev.map((row) => (row.key === ct.key ? { ...row, name: e.target.value } : row)),
                        )
                      }
                      placeholder="Full name"
                    />
                    <input
                      className="input"
                      value={ct.role}
                      onChange={(e) =>
                        setCContacts((prev) =>
                          prev.map((row) => (row.key === ct.key ? { ...row, role: e.target.value } : row)),
                        )
                      }
                      placeholder="Role (Buyer, AP)"
                    />
                    <input
                      className="input"
                      value={ct.email}
                      onChange={(e) =>
                        setCContacts((prev) =>
                          prev.map((row) => (row.key === ct.key ? { ...row, email: e.target.value } : row)),
                        )
                      }
                      placeholder="Email"
                    />
                    <input
                      className="input"
                      value={ct.phone}
                      onChange={(e) =>
                        setCContacts((prev) =>
                          prev.map((row) => (row.key === ct.key ? { ...row, phone: e.target.value } : row)),
                        )
                      }
                      placeholder="Phone"
                    />
                    <label style={{ display: "inline-flex", alignItems: "center", gap: 4, fontSize: "var(--text-xs)" }}>
                      <input
                        type="checkbox"
                        checked={ct.is_primary}
                        onChange={(e) =>
                          setCContacts((prev) =>
                            prev.map((row) => ({
                              ...row,
                              is_primary: row.key === ct.key ? e.target.checked : false,
                            })),
                          )
                        }
                      />
                      <span>Primary</span>
                    </label>
                    <button
                      type="button"
                      className="btn btn-icon btn-ghost"
                      onClick={() => setCContacts((prev) => prev.filter((row) => row.key !== ct.key))}
                      aria-label="Remove contact"
                    >
                      <Trash2 size={12} />
                    </button>
                  </div>
                ))
              )}
            </div>
          </div>
        </form>
      </DrawerModal>
    </div>
  );
}
