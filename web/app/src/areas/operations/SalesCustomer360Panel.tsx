import React, { useEffect, useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  Calendar, CheckCircle2, Copy, CreditCard,
  Mail, MapPin, Package, Phone, Plus, RotateCcw, Save, Search,
  Trash2, TrendingUp, UserPlus, Users,
} from "lucide-react";
import { bomcadApi } from "../../api/client";
import { DrawerModal } from "../../components/DrawerModal";
import { RowActionMenu } from "../../components/RowActionMenu";
import { formatEnumLabel, formatStatusLabel } from "../../lib/enumLabels";
import { countOf, formatMoney, formatShortDate, parseDecimal, paymentTermsLabel, todayIsoDate } from "../../lib/format";
import { useAppState, useCapabilities } from "../../state/AppStateContext";
import { emitNavHints } from "../../lib/navHints";
import { jobStatus, useJobs, visitWhen } from "../issues/work";
import { customerSearchText } from "./customerSearch";
import { CUSTOMER_TIER_OPTIONS } from "../../types/domain";
import type { CustomerContactRecord, CustomerRecord, InspectedRecord, ItemRecord, PostalAddress } from "../../types/domain";
import type { ExtendedCustomerRecord } from "./SalesOrderModal";

export interface SalesCustomer360PanelProps {
  tenant: string;
  company: string;
  isLiveServerConnected: boolean;
  customers: Array<{ id: string; version: number; data: ExtendedCustomerRecord }>;
  customerId: string | null;
  onSelectCustomer: (id: string) => void;
  onOpenOrder: (orderId: string) => void;
  onOpenQuote: (quoteId: string) => void;
  onCreateOrderForCustomer: (customerId: string) => void;
  onOpenBooksReceivables: () => void;
  onRequestFinanceRelease?: (customerId: string, customerName: string) => void;
  onInspect: (rec: InspectedRecord) => void;
  onToast: (toast: { tone: "ok" | "warn" | "error" | "info"; title: string; detail?: string }) => void;
  onError: (context: string, err: unknown) => void;
}

type CrmInnerTab = "overview" | "opportunities" | "activities" | "shipto" | "blanket" | "rmas";
interface DraftAddress { street: string; street2: string; city: string; state: string; postal_code: string; country_iso2: string }
interface DraftContact { key: string; id: string; name: string; role: string; email: string; phone: string; is_primary: boolean }
interface CrmOpportunityDto {
  id: string; title: string; customer_id: string; customer_name?: string; stage: string; amount: string;
  currency?: string; probability_pct: number; weighted_amount?: string; expected_close_date?: string;
  owner_name?: string; next_step?: string | null;
}
interface CrmForecastDto {
  open_count: number; total_unweighted: string; total_weighted: string; closed_won_total: string;
  by_stage: Array<{ stage: string; count: number; unweighted_total: string; weighted_total: string }>;
}
interface CrmActivityDto {
  id: string; customer_id: string; customer_name?: string; kind: string; subject: string; summary?: string;
  outcome?: string | null; contact_name?: string | null; contact_email?: string | null; contact_phone?: string | null;
  mailto_href?: string | null; tel_href?: string | null; occurred_at?: string;
  follow_up_due_date?: string | null; follow_up_completed?: boolean; is_overdue?: boolean;
}
interface CrmShipToDto {
  id: string; label: string; recipient_name?: string | null; phone?: string | null;
  address: PostalAddress; delivery_instructions?: string | null; is_default: boolean;
}
interface CrmBlanketOrderDto {
  id: string; customer_id: string; blanket_po_number: string; valid_from: string; valid_until: string;
  currency: string; status: string; agreed_qty: string; released_qty: string; remaining_qty: string;
  remaining_value: string; release_count: number;
  lines: Array<{ line_no: number; item_id: string; description: string; remaining_qty: string }>;
}
interface CrmRmaDto {
  id: string; customer_id: string; sales_order_id?: string | null; plant_id: string; currency: string;
  status: string; reason: string; authorized_total: string; credit_memo_id?: string | null;
  lines: Array<{ line_no: number; item_id: string; qty_remaining: string; qty_received?: string }>;
}

const OPP_STAGES = [
  { value: "lead", label: "Lead" },
  { value: "qualified", label: "Qualified" },
  { value: "proposal", label: "Proposal" },
  { value: "negotiation", label: "Negotiation" },
  { value: "closed_won", label: "Closed Won" },
  { value: "closed_lost", label: "Closed Lost" },
] as const;

const ACTIVITY_KINDS = [
  { value: "call", label: "Call" },
  { value: "email", label: "Email" },
  { value: "meeting", label: "Meeting" },
  { value: "note", label: "Note" },
] as const;

const INNER_TABS: Array<{ id: CrmInnerTab; label: string }> = [
  { id: "overview", label: "Overview" },
  { id: "opportunities", label: "Pipeline" },
  { id: "activities", label: "Activity" },
  { id: "shipto", label: "Ship-to" },
  { id: "blanket", label: "Blanket POs" },
  { id: "rmas", label: "Returns" },
];

const stageLabel = (stage: string) => OPP_STAGES.find((s) => s.value === stage)?.label ?? formatEnumLabel(stage);
const toDraftAddr = (addr?: PostalAddress | null): DraftAddress => ({
  street: addr?.street ?? "", street2: addr?.street2 ?? "", city: addr?.city ?? "",
  state: addr?.state ?? "", postal_code: addr?.postal_code ?? "", country_iso2: addr?.country_iso2 ?? "US",
});
const toAddrOrUndefined = (d: DraftAddress): PostalAddress | undefined =>
  !d.street.trim() && !d.city.trim() && !d.state.trim() && !d.postal_code.trim()
    ? undefined
    : { street: d.street.trim(), street2: d.street2.trim() || undefined, city: d.city.trim(), state: d.state.trim(), postal_code: d.postal_code.trim(), country_iso2: d.country_iso2.trim().toUpperCase() || "US" };
const formatAddr = (addr?: PostalAddress | null) =>
  !addr ? "" : [addr.street, addr.street2, [addr.city, addr.state, addr.postal_code].filter(Boolean).join(", "), addr.country_iso2].map((p) => (p ?? "").trim()).filter(Boolean).join(" · ");
const formatEventTime = (iso: string) => {
  if (!iso) return "—";
  const d = new Date(iso);
  return Number.isNaN(d.getTime()) ? iso : d.toLocaleString(undefined, { month: "short", day: "numeric", year: "numeric", hour: "numeric", minute: "2-digit" });
};
const asStr = (val: unknown, fallback = "—") =>
  val === null || val === undefined ? fallback : typeof val === "string" ? val.trim() || fallback : typeof val === "number" || typeof val === "boolean" ? String(val) : fallback;
const UUID_RE = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
const looksLikeUuid = (s: string) => UUID_RE.test(s.trim());
const resolveAuditActor = (ev: Record<string, unknown>) => {
  const actorName = asStr(ev.actor_name, "");
  if (actorName && !looksLikeUuid(actorName)) return actorName;
  const actorId = asStr(ev.actor_id, "");
  if (!actorId) return "—";
  return looksLikeUuid(actorId) ? "Team member" : actorId;
};
const addDays = (baseIso: string, days: number) => {
  const d = new Date(`${baseIso}T00:00:00Z`);
  d.setUTCDate(d.getUTCDate() + days);
  return d.toISOString().slice(0, 10);
};

export function SalesCustomer360Panel({
  tenant, company, isLiveServerConnected, customers, customerId, onSelectCustomer,
  onOpenOrder, onOpenQuote, onCreateOrderForCustomer, onOpenBooksReceivables,
  onRequestFinanceRelease, onInspect, onToast, onError,
}: SalesCustomer360PanelProps) {
  const caps = useCapabilities();
  const { activeTenant, activeCompany, navigate } = useAppState();
  const canReadJobs = isLiveServerConnected && caps.can_read_all && tenant === activeTenant && company === activeCompany;
  const jobs = useJobs(canReadJobs);
  const canEditCustomers = !caps.is_agent && (caps.can_write_sales || caps.can_manage_credit_and_blocks || caps.is_admin);
  const canWriteSales = !caps.is_agent && (caps.can_write_sales || caps.is_admin);
  const canRequestRelease = !caps.is_agent && (caps.can_write_sales || caps.can_write_draft || caps.is_admin);
  const canManageOwner = !caps.is_agent && (caps.can_write_sales || caps.can_manage_finance_master || caps.is_admin);
  const canCreateRma = !caps.is_agent && (caps.can_write_sales || caps.can_manage_quality || caps.is_admin);
  const canReceiveRma = !caps.is_agent && (caps.can_post_stock || caps.can_manage_quality || caps.is_admin);
  const canCreditRma = !caps.is_agent && (caps.can_post_journal || caps.can_manage_finance_master || caps.is_admin);
  const queryClient = useQueryClient();

  const invalidate = (...keys: Array<readonly unknown[]>) =>
    Promise.all(keys.map((queryKey) => queryClient.invalidateQueries({ queryKey })));

  const [search, setSearch] = useState("");
  const selectedCustomerId = customers.find(({ id, data }) =>
    id === customerId || data.id === customerId || data.code === customerId
  )?.id ?? customerId ?? customers[0]?.id ?? null;
  const [innerTab, setInnerTab] = useState<CrmInnerTab>("overview");

  // Customer Add/Edit modal state
  const [editorOpen, setEditorOpen] = useState(false);
  const [editingEntry, setEditingEntry] = useState<{ id: string; version: number; data: ExtendedCustomerRecord } | null>(null);
  const [cForm, setCForm] = useState({
    id: "", code: "", name: "", email: "", phone: "", terms: "30", creditLimit: "",
    creditHold: false, deliveryBlock: "", billingBlock: "", taxExempt: false,
    exemptionCert: "", tier: "Standard", priceListId: "",
  });
  const [cBillingAddr, setCBillingAddr] = useState<DraftAddress>(() => toDraftAddr(null));
  const [cShippingAddr, setCShippingAddr] = useState<DraftAddress>(() => toDraftAddr(null));
  const [cContacts, setCContacts] = useState<DraftContact[]>([]);
  const [savingCustomer, setSavingCustomer] = useState(false);

  // CRM subtab form states
  const [oppScopeAll, setOppScopeAll] = useState(false);
  const [newOppOpen, setNewOppOpen] = useState(false);
  const [oppForm, setOppForm] = useState({ title: "", stage: "qualified", amount: "", prob: "40", closeDate: addDays(todayIsoDate(), 30), nextStep: "" });
  const [savingOpp, setSavingOpp] = useState(false);

  const [newActOpen, setNewActOpen] = useState(false);
  const [actForm, setActForm] = useState({ kind: "call", subject: "", summary: "", outcome: "", contactName: "", contactEmail: "", contactPhone: "", dueDate: "" });
  const [savingAct, setSavingAct] = useState(false);

  const [ownerSelect, setOwnerSelect] = useState("");
  const [savingOwner, setSavingOwner] = useState(false);
  const [newShipToOpen, setNewShipToOpen] = useState(false);
  const [stForm, setStForm] = useState({ label: "", recipient: "", phone: "", street: "", city: "", state: "", zip: "", country: "US", instr: "", isDefault: false });
  const [savingShipTo, setSavingShipTo] = useState(false);

  const [newBlanketOpen, setNewBlanketOpen] = useState(false);
  const [bForm, setBForm] = useState({ poNum: "", from: todayIsoDate(), until: addDays(todayIsoDate(), 180) });
  const [bLines, setBLines] = useState<Array<{ key: string; itemId: string; desc: string; qty: string; price: string }>>([
    { key: "bl-1", itemId: "", desc: "", qty: "100", price: "50.00" },
  ]);
  const [savingBlanket, setSavingBlanket] = useState(false);
  const [releaseTarget, setReleaseTarget] = useState<CrmBlanketOrderDto | null>(null);
  const [releaseDate, setReleaseDate] = useState(() => addDays(todayIsoDate(), 14));
  const [releaseLineQtys, setReleaseLineQtys] = useState<Record<number, string>>({});
  const [releasingBlanket, setReleasingBlanket] = useState(false);

  const [newRmaOpen, setNewRmaOpen] = useState(false);
  const [rmaForm, setRmaForm] = useState({ soId: "", reason: "", itemId: "", qty: "1", price: "", disposition: "quarantine" });
  const [savingRma, setSavingRma] = useState(false);
  const [receiveTarget, setReceiveTarget] = useState<CrmRmaDto | null>(null);
  const [receiveBucket, setReceiveBucket] = useState<"quarantine" | "unrestricted">("quarantine");
  const [receiveSloc, setReceiveSloc] = useState("RMA-QUAR");
  const [receiveNotes, setReceiveNotes] = useState("");
  const [receivingRma, setReceivingRma] = useState(false);
  const [creditingRmaId, setCreditingRmaId] = useState<string | null>(null);
  const [escalatingRmaId, setEscalatingRmaId] = useState<string | null>(null);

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

  const ordersReadinessQuery = useQuery({
    queryKey: ["sales-orders-readiness", tenant, company],
    queryFn: () => bomcadApi.getSalesOrdersReadinessSummary(tenant, company),
    enabled: isLiveServerConnected && innerTab === "overview",
    retry: false,
  });
  const readinessByOrder = ordersReadinessQuery.data?.by_order ?? {};

  const opportunitiesQuery = useQuery({
    queryKey: ["crm-opportunities", tenant, company, oppScopeAll ? "all" : selectedCustomerId],
    queryFn: async () => (await bomcadApi.listCrmOpportunities(tenant, { company, customer_id: oppScopeAll ? undefined : selectedCustomerId ?? undefined })) as unknown as { opportunities: CrmOpportunityDto[] },
    enabled: isLiveServerConnected && Boolean(selectedCustomerId) && innerTab === "opportunities",
    retry: false,
  });

  const forecastQuery = useQuery({
    queryKey: ["crm-forecast", tenant],
    queryFn: async () => (await bomcadApi.getCrmForecast(tenant)) as unknown as CrmForecastDto,
    enabled: isLiveServerConnected && innerTab === "opportunities",
    retry: false,
  });

  const activitiesQuery = useQuery({
    queryKey: ["crm-activities", tenant, selectedCustomerId],
    queryFn: async () => (await bomcadApi.listCustomerActivities(tenant, selectedCustomerId!)) as unknown as {
      mailto_href?: string | null; tel_href?: string | null; customer_email?: string | null; customer_phone?: string | null; activities: CrmActivityDto[];
    },
    enabled: isLiveServerConnected && Boolean(selectedCustomerId) && innerTab === "activities",
    retry: false,
  });

  const followUpsQuery = useQuery({
    queryKey: ["crm-follow-ups", tenant],
    queryFn: async () => (await bomcadApi.listCrmFollowUps(tenant)) as unknown as { overdue_count: number; follow_ups: CrmActivityDto[] },
    enabled: isLiveServerConnected && innerTab === "activities",
    retry: false,
  });

  const shipToQuery = useQuery({
    queryKey: ["crm-ship-to", tenant, selectedCustomerId],
    queryFn: async () => (await bomcadApi.listCustomerShipTo(tenant, selectedCustomerId!)) as unknown as {
      account_owner?: { owner_user_id?: string | null; owner_name?: string | null; owner_email?: string | null } | null;
      locations: CrmShipToDto[];
    },
    enabled: isLiveServerConnected && Boolean(selectedCustomerId) && innerTab === "shipto",
    retry: false,
  });

  const membersQuery = useQuery({
    queryKey: ["tenant-members-crm", tenant],
    queryFn: async () => { try { return await bomcadApi.listTenantMembers(tenant); } catch { return { tenant, members: [] }; } },
    enabled: isLiveServerConnected && innerTab === "shipto",
    retry: false,
  });

  const blanketOrdersQuery = useQuery({
    queryKey: ["crm-blanket-orders", tenant, company],
    queryFn: async () => (await bomcadApi.listBlanketOrders(tenant, { company })) as unknown as { blanket_orders: CrmBlanketOrderDto[] },
    enabled: isLiveServerConnected && innerTab === "blanket",
    retry: false,
  });

  const rmasQuery = useQuery({
    queryKey: ["crm-rmas", tenant, company],
    queryFn: async () => (await bomcadApi.listCrmRmas(tenant, { company })) as unknown as { rmas: CrmRmaDto[] },
    enabled: isLiveServerConnected && innerTab === "rmas",
    retry: false,
  });

  const catalogItemsQuery = useQuery({
    queryKey: ["master-items-sales", tenant],
    queryFn: () => bomcadApi.listMaster<ItemRecord>(tenant, "items", { company, limit: 250 }),
    enabled: isLiveServerConnected && (innerTab === "blanket" || innerTab === "rmas"),
    retry: false,
  });
  const catalogItems = useMemo(() => (catalogItemsQuery.data?.items ?? []).filter((it) => !it.archived), [catalogItemsQuery.data]);

  useEffect(() => {
    setOwnerSelect(shipToQuery.data?.account_owner?.owner_user_id ?? "");
  }, [shipToQuery.data?.account_owner?.owner_user_id, selectedCustomerId]);

  const filteredCustomers = useMemo(() => {
    const q = search.trim().toLowerCase();
    if (!q) return customers;
    return customers.filter((entry) => customerSearchText(entry.data).includes(q));
  }, [customers, search]);

  const selectedEntry = useMemo(() => customers.find((c) => c.id === selectedCustomerId) ?? null, [customers, selectedCustomerId]);
  const c360 = customer360Query.data ?? null;
  const customerBlankets = useMemo(() => (blanketOrdersQuery.data?.blanket_orders ?? []).filter((b) => !selectedCustomerId || b.customer_id === selectedCustomerId), [blanketOrdersQuery.data, selectedCustomerId]);
  const customerRmas = useMemo(() => (rmasQuery.data?.rmas ?? []).filter((r) => !selectedCustomerId || r.customer_id === selectedCustomerId), [rmasQuery.data, selectedCustomerId]);
  const customerOrders = useMemo(() => c360?.orders ?? [], [c360]);
  const selectedRmaOrder = useMemo(
    () => customerOrders.find((o) => o.id === rmaForm.soId) ?? null,
    [customerOrders, rmaForm.soId],
  );

  const inspectCustomer360 = () => {
    if (!c360) return;
    const { customer: cust, credit: cr } = c360;
    onInspect({
      id: cust.id, kind: "Customer 360", area: "operations", title: cust.name,
      subtitle: cust.code ? `Code ${cust.code}` : undefined,
      status: cr.credit_hold ? { label: "Credit Hold", tone: "red" } : cust.delivery_block || cust.billing_block ? { label: "Account Block", tone: "orange" } : { label: "In Good Standing", tone: "green" },
      deepLink: `bomcad://${tenant}/operations/sales/customers/${cust.id}`,
      sections: [
        {
          title: "Credit & Exposure",
          items: [
            { label: "Credit Limit", value: cr.limit ? formatMoney(cr.limit) : "No limit", mono: true },
            { label: "Open AR (Invoices)", value: formatMoney(cr.open_ar), mono: true },
            { label: "Open SO Backlog", value: formatMoney(cr.open_so_backlog), mono: true },
            { label: "Total Exposure", value: formatMoney(cr.total_exposure), mono: true },
            { label: "Utilization", value: cr.utilization_pct != null ? `${String(cr.utilization_pct)}%` : "—", mono: true, tone: cr.utilization_pct != null && parseDecimal(String(cr.utilization_pct)) >= 95 ? "red" : "teal" },
          ],
        },
        {
          title: "Commercial Profile",
          items: [
            { label: "Customer Tier", value: cust.customer_tier || "Standard" },
            { label: "Price List", value: cust.price_list_id || "Default", mono: true },
            { label: "Payment Terms", value: paymentTermsLabel(cust.payment_terms_days ?? 30) },
            { label: "Tax Status", value: cust.tax_exempt ? `Exempt (${cust.exemption_cert_no || "Missing Cert"})` : "Taxable" },
            { label: "Contacts", value: String(c360.contacts.length), mono: true },
          ],
        },
      ],
    });
  };

  const openAddCustomer = () => {
    const nextNum = 100 + customers.length + 1;
    setEditingEntry(null);
    setCForm({ id: `CUST-${nextNum}`, code: `CUST-${nextNum}`, name: "", email: "", phone: "", terms: "30", creditLimit: "", creditHold: false, deliveryBlock: "", billingBlock: "", taxExempt: false, exemptionCert: "", tier: "Standard", priceListId: "" });
    setCBillingAddr(toDraftAddr(null));
    setCShippingAddr(toDraftAddr(null));
    setCContacts([{ key: `ct-${Date.now()}`, id: "CONT-1", name: "", role: "Buyer", email: "", phone: "", is_primary: true }]);
    setEditorOpen(true);
  };

  const openEditCustomer = (entry: { id: string; version: number; data: ExtendedCustomerRecord }) => {
    const c = entry.data;
    setEditingEntry(entry);
    setCForm({
      id: c.id || entry.id, code: c.code || c.id || entry.id, name: c.name || "", email: c.email || "",
      phone: c.phone || "", terms: String(c.payment_terms_days ?? 30), creditLimit: c.credit_limit ?? "",
      creditHold: Boolean(c.credit_hold), deliveryBlock: c.delivery_block ?? "", billingBlock: c.billing_block ?? "",
      taxExempt: Boolean(c.tax_exempt), exemptionCert: c.exemption_cert_no ?? "", tier: c.customer_tier || "Standard",
      priceListId: c.price_list_id ?? "",
    });
    setCBillingAddr(toDraftAddr(c.billing_address));
    setCShippingAddr(toDraftAddr(c.shipping_address));
    setCContacts((c.contacts ?? []).map((ct, idx) => ({ key: `edit-ct-${idx}-${ct.id}`, id: ct.id || `CONT-${idx + 1}`, name: ct.name || "", role: ct.role || "", email: ct.email || "", phone: ct.phone || "", is_primary: Boolean(ct.is_primary) })));
    setEditorOpen(true);
  };

  const handleSaveCustomer = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!isLiveServerConnected) return;
    if (!cForm.id.trim() || !cForm.name.trim()) {
      onToast({ tone: "error", title: "Customer ID and Name are required." });
      return;
    }
    const validContacts: CustomerContactRecord[] = cContacts
      .filter((ct) => ct.name.trim() || ct.email.trim() || ct.phone.trim())
      .map((ct, idx) => ({ id: ct.id.trim() || `CONT-${idx + 1}`, name: ct.name.trim() || ct.email.trim() || `Contact ${idx + 1}`, role: ct.role.trim() || undefined, email: ct.email.trim() || undefined, phone: ct.phone.trim() || undefined, is_primary: ct.is_primary }));
    const payload: CustomerRecord = {
      ...(editingEntry?.data ?? {}),
      id: cForm.id.trim(), company, code: cForm.code.trim() || cForm.id.trim(), name: cForm.name.trim(),
      email: cForm.email.trim() || undefined, phone: cForm.phone.trim() || undefined,
      payment_terms_days: Number(cForm.terms),
      credit_limit: caps.can_manage_credit_and_blocks ? (cForm.creditLimit.trim() ? parseDecimal(cForm.creditLimit).toFixed(2) : undefined) : editingEntry?.data.credit_limit,
      credit_hold: caps.can_manage_credit_and_blocks ? cForm.creditHold : Boolean(editingEntry?.data.credit_hold),
      delivery_block: caps.can_manage_credit_and_blocks ? cForm.deliveryBlock.trim() || null : editingEntry?.data.delivery_block ?? null,
      billing_block: caps.can_manage_credit_and_blocks ? cForm.billingBlock.trim() || null : editingEntry?.data.billing_block ?? null,
      tax_exempt: cForm.taxExempt, exemption_cert_no: cForm.exemptionCert.trim() || undefined,
      customer_tier: cForm.tier.trim() || null, price_list_id: cForm.priceListId.trim() || null,
      billing_address: toAddrOrUndefined(cBillingAddr), shipping_address: toAddrOrUndefined(cShippingAddr), contacts: validContacts,
    };
    setSavingCustomer(true);
    try {
      if (editingEntry) await bomcadApi.updateMaster(tenant, "customers", editingEntry.id, editingEntry.version, payload as unknown as Record<string, unknown>);
      else await bomcadApi.createMaster(tenant, "customers", payload as unknown as Record<string, unknown>);
      await invalidate(
        ["master-customers-cpq", tenant],
        ["master-contacts", tenant, "customers"],
        ["books-service-customers", tenant],
        ["master-sales-orders", tenant],
        ["sales-customer-360", tenant],
        ["sales-orders-readiness", tenant],
        ["sales-order-diagnostics", tenant],
      );
      onSelectCustomer(payload.id);
      setEditorOpen(false);
      onToast({
        tone: "ok", title: (editingEntry ? "Updated " : "Added ") + payload.name,
        detail: validContacts.length ? countOf(validContacts.length, "contact") + " saved." : undefined,
      });
    } catch (err) {
      onError(editingEntry ? `Save customer ${payload.id}` : "Create customer", err);
    } finally {
      setSavingCustomer(false);
    }
  };

  const handleCreateOpp = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!selectedCustomerId || !oppForm.title.trim()) return;
    setSavingOpp(true);
    try {
      await bomcadApi.createCrmOpportunity(tenant, {
        company, customer_id: selectedCustomerId, title: oppForm.title.trim(), stage: oppForm.stage,
        amount: Math.max(0, parseDecimal(oppForm.amount)).toFixed(2),
        probability_pct: Number.parseInt(oppForm.prob, 10) || undefined,
        expected_close_date: oppForm.closeDate || undefined, next_step: oppForm.nextStep.trim() || undefined,
      });
      await invalidate(["crm-opportunities", tenant], ["crm-forecast", tenant]);
      setOppForm((p) => ({ ...p, title: "", amount: "", nextStep: "" }));
      setNewOppOpen(false);
      onToast({ tone: "ok", title: "Opportunity created" });
    } catch (err) { onError("Create opportunity", err); } finally { setSavingOpp(false); }
  };

  const handlePatchOppStage = async (oppId: string, stage: string) => {
    try {
      await bomcadApi.patchCrmOpportunity(tenant, oppId, { company, stage });
      await invalidate(["crm-opportunities", tenant], ["crm-forecast", tenant]);
      onToast({ tone: "ok", title: `Opportunity moved to ${stageLabel(stage)}` });
    } catch (err) { onError("Update opportunity stage", err); }
  };

  const handleCreateActivity = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!selectedCustomerId || !actForm.subject.trim()) return;
    setSavingAct(true);
    try {
      await bomcadApi.createCustomerActivity(tenant, selectedCustomerId, {
        company, kind: actForm.kind, subject: actForm.subject.trim(), summary: actForm.summary.trim(),
        outcome: actForm.outcome.trim() || undefined, contact_name: actForm.contactName.trim() || undefined,
        contact_email: actForm.contactEmail.trim() || undefined, contact_phone: actForm.contactPhone.trim() || undefined,
        follow_up_due_date: actForm.dueDate || undefined,
      });
      await invalidate(["crm-activities", tenant, selectedCustomerId], ["crm-follow-ups", tenant]);
      setActForm((p) => ({ ...p, subject: "", summary: "", outcome: "", dueDate: "" }));
      setNewActOpen(false);
      onToast({ tone: "ok", title: "Activity logged" });
    } catch (err) { onError("Log customer activity", err); } finally { setSavingAct(false); }
  };

  const handleCompleteFollowUp = async (activityId: string) => {
    try {
      await bomcadApi.patchCrmActivity(tenant, activityId, { company, follow_up_completed: true });
      await invalidate(["crm-activities", tenant, selectedCustomerId], ["crm-follow-ups", tenant]);
      onToast({ tone: "ok", title: "Follow-up marked complete" });
    } catch (err) { onError("Complete follow-up", err); }
  };

  const handleAssignOwner = async () => {
    if (!selectedCustomerId || !ownerSelect) return;
    setSavingOwner(true);
    try {
      await bomcadApi.patchCustomerOwner(tenant, selectedCustomerId, { company, owner_user_id: ownerSelect });
      await invalidate(["crm-ship-to", tenant, selectedCustomerId]);
      onToast({ tone: "ok", title: "Account owner updated" });
    } catch (err) { onError("Assign account owner", err); } finally { setSavingOwner(false); }
  };

  const handleCreateShipTo = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!selectedCustomerId || !stForm.label.trim() || !stForm.street.trim()) return;
    setSavingShipTo(true);
    try {
      await bomcadApi.createCustomerShipTo(tenant, selectedCustomerId, {
        company, label: stForm.label.trim(), recipient_name: stForm.recipient.trim() || undefined,
        phone: stForm.phone.trim() || undefined, street: stForm.street.trim(), city: stForm.city.trim(),
        state: stForm.state.trim(), postal_code: stForm.zip.trim(), country_iso2: stForm.country.trim().toUpperCase() || "US",
        delivery_instructions: stForm.instr.trim() || undefined, is_default: stForm.isDefault,
      });
      await invalidate(
        ["crm-ship-to", tenant, selectedCustomerId],
        ["sales-customer-360", tenant],
        ["master-customers-cpq", tenant],
        ["master-sales-orders", tenant],
        ["sales-orders-readiness", tenant],
        ["sales-order-diagnostics", tenant],
      );
      setStForm({ label: "", recipient: "", phone: "", street: "", city: "", state: "", zip: "", country: "US", instr: "", isDefault: false });
      setNewShipToOpen(false);
      onToast({ tone: "ok", title: "Ship-to location saved" });
    } catch (err) { onError("Add ship-to location", err); } finally { setSavingShipTo(false); }
  };

  const handleDeleteShipTo = async (locId: string) => {
    if (!selectedCustomerId) return;
    try {
      await bomcadApi.deleteCustomerShipTo(tenant, selectedCustomerId, locId);
      await invalidate(
        ["crm-ship-to", tenant, selectedCustomerId],
        ["sales-customer-360", tenant],
        ["master-customers-cpq", tenant],
        ["master-sales-orders", tenant],
        ["sales-orders-readiness", tenant],
        ["sales-order-diagnostics", tenant],
      );
      onToast({ tone: "ok", title: "Ship-to location removed" });
    } catch (err) { onError("Delete ship-to location", err); }
  };

  const handleCreateBlanket = async (e: React.FormEvent) => {
    e.preventDefault();
    const validLines = bLines
      .filter((l) => l.itemId.trim())
      .map((l) => ({
        item_id: l.itemId.trim(),
        description: l.desc.trim() || undefined,
        agreed_qty: Math.max(1, parseDecimal(l.qty)).toString(),
        unit_price: Math.max(0, parseDecimal(l.price)).toFixed(2),
        unit: "ea",
      }));
    if (!selectedCustomerId || !bForm.poNum.trim() || validLines.length === 0) {
      onToast({ tone: "error", title: "Enter a Blanket PO # and select at least one item." });
      return;
    }
    setSavingBlanket(true);
    try {
      await bomcadApi.createBlanketOrder(tenant, {
        company, customer_id: selectedCustomerId, blanket_po_number: bForm.poNum.trim(),
        valid_from: bForm.from, valid_until: bForm.until,
        lines: validLines,
      });
      await invalidate(["crm-blanket-orders", tenant]);
      setBForm((p) => ({ ...p, poNum: "" }));
      setBLines([{ key: `bl-${Date.now()}`, itemId: "", desc: "", qty: "100", price: "50.00" }]);
      setNewBlanketOpen(false);
      onToast({ tone: "ok", title: "Blanket PO created", detail: `${countOf(validLines.length, "line")} registered.` });
    } catch (err) { onError("Create blanket PO", err); } finally { setSavingBlanket(false); }
  };

  const openReleaseBlanket = (b: CrmBlanketOrderDto) => {
    setReleaseTarget(b);
    const nextQtys: Record<number, string> = {};
    for (const line of b.lines) {
      const rem = parseDecimal(line.remaining_qty);
      nextQtys[line.line_no] = rem > 0 ? String(rem) : "0";
    }
    setReleaseLineQtys(nextQtys);
    const preferred = addDays(todayIsoDate(), 14);
    const clamped = preferred < b.valid_from ? b.valid_from : preferred > b.valid_until ? b.valid_until : preferred;
    setReleaseDate(clamped);
  };

  const handleReleaseBlanket = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!releaseTarget) return;
    const linesToRelease = releaseTarget.lines
      .map((line) => ({
        line_no: line.line_no,
        item_id: line.item_id,
        qtyNum: parseDecimal(releaseLineQtys[line.line_no] ?? "0"),
        remNum: parseDecimal(line.remaining_qty),
      }))
      .filter((l) => l.qtyNum > 0);
    if (linesToRelease.length === 0) {
      onToast({ tone: "error", title: "Enter a release quantity for at least one line." });
      return;
    }
    const overLine = linesToRelease.find((l) => l.qtyNum > l.remNum);
    if (overLine) {
      onToast({
        tone: "error",
        title: `Release qty exceeds remaining balance on ${overLine.item_id}`,
        detail: `Max remaining: ${overLine.remNum}.`,
      });
      return;
    }
    setReleasingBlanket(true);
    try {
      const res = (await bomcadApi.releaseBlanketOrder(tenant, releaseTarget.id, {
        company,
        requested_date: releaseDate,
        lines: linesToRelease.map((l) => ({
          line_no: l.line_no,
          item_id: l.item_id,
          release_qty: String(l.qtyNum),
        })),
      })) as Record<string, unknown>;
      await invalidate(["crm-blanket-orders", tenant], ["master-sales-orders", tenant], ["sales-customer-360", tenant]);
      const soObj = (res.sales_order ?? res.order ?? {}) as Record<string, unknown>;
      const soId = typeof soObj.id === "string" ? soObj.id : typeof res.sales_order_id === "string" ? res.sales_order_id : "";
      setReleaseTarget(null);
      onToast({
        tone: "ok",
        title: soId ? `Released Sales Order ${soId}` : "Blanket release created",
        detail: `${countOf(linesToRelease.length, "line")} scheduled for ${releaseDate}.`,
      });
    } catch (err) { onError("Release blanket PO", err); } finally { setReleasingBlanket(false); }
  };

  const handleCreateRma = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!selectedCustomerId || !rmaForm.reason.trim() || !rmaForm.itemId.trim()) return;
    setSavingRma(true);
    try {
      await bomcadApi.createCrmRma(tenant, {
        company, customer_id: selectedCustomerId, sales_order_id: rmaForm.soId.trim() || undefined,
        reason: rmaForm.reason.trim(),
        lines: [{ item_id: rmaForm.itemId.trim(), qty_authorized: Math.max(1, parseDecimal(rmaForm.qty)).toString(), unit_price: rmaForm.price.trim() ? parseDecimal(rmaForm.price).toFixed(2) : undefined, disposition: rmaForm.disposition }],
      });
      await invalidate(["crm-rmas", tenant]);
      setRmaForm((p) => ({ ...p, soId: "", reason: "", itemId: "", price: "" }));
      setNewRmaOpen(false);
      onToast({ tone: "ok", title: "RMA authorized" });
    } catch (err) { onError("Create RMA", err); } finally { setSavingRma(false); }
  };

  const handleReceiveRma = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!receiveTarget) return;
    const linesToReceive = receiveTarget.lines.filter((l) => parseDecimal(l.qty_remaining) > 0).map((l) => ({ item_id: l.item_id, qty_received: l.qty_remaining }));
    if (linesToReceive.length === 0) return;
    setReceivingRma(true);
    try {
      await bomcadApi.receiveCrmRma(tenant, receiveTarget.id, {
        company, bucket: receiveBucket, storage_location: receiveSloc.trim() || undefined,
        inspection_notes: receiveNotes.trim() || undefined, lines: linesToReceive,
      });
      await invalidate(["crm-rmas", tenant]);
      setReceiveTarget(null);
      setReceiveNotes("");
      onToast({ tone: "ok", title: `Received return stock for ${receiveTarget.id}` });
    } catch (err) { onError("Receive RMA return", err); } finally { setReceivingRma(false); }
  };

  const handleIssueRmaCredit = async (rma: CrmRmaDto) => {
    setCreditingRmaId(rma.id);
    try {
      const res = (await bomcadApi.issueCrmRmaCreditMemo(tenant, rma.id, { company })) as Record<string, unknown>;
      await invalidate(
        ["crm-rmas", tenant],
        ["sales-customer-360", tenant],
        ["sales-orders-readiness", tenant],
        ["sales-order-diagnostics", tenant],
      );
      const creditMemoObj =
        res.credit_memo && typeof res.credit_memo === "object"
          ? (res.credit_memo as Record<string, unknown>)
          : null;
      const cmId =
        typeof creditMemoObj?.credit_memo_id === "string" && creditMemoObj.credit_memo_id.trim()
          ? creditMemoObj.credit_memo_id
          : typeof res.credit_memo_id === "string"
            ? res.credit_memo_id
            : "";
      onToast({ tone: "ok", title: cmId ? `Issued Credit Memo ${cmId}` : `Issued credit memo for ${rma.id}` });
    } catch (err) { onError("Issue RMA credit memo", err); } finally { setCreditingRmaId(null); }
  };

  const handleEscalateRmaToFinance = async (rma: CrmRmaDto) => {
    setEscalatingRmaId(rma.id);
    try {
      const custName = c360?.customer.name ?? selectedEntry?.data.name ?? rma.customer_id;
      const res = await bomcadApi.createHubEscalation(tenant, {
        company,
        department: "finance",
        title: `Credit memo requested for RMA ${rma.id}`,
        summary: `Requesting Finance to issue AR credit memo (${formatMoney(rma.authorized_total, rma.currency)}) for RMA ${rma.id}${rma.sales_order_id ? ` (SO ${rma.sales_order_id})` : ""} — ${rma.reason}. Status: ${formatStatusLabel(rma.status)}.`,
        priority: "normal",
        pre_order: false,
        entity_kind: rma.sales_order_id ? "sales_order" : "customer",
        entity_id: rma.sales_order_id || rma.customer_id,
        customer_id: rma.customer_id,
        customer_name: custName,
      });
      const ticketId = String(
        res.id ?? (res.escalation as Record<string, unknown> | undefined)?.id ?? "",
      );
      await invalidate(["hub-escalations-summary", tenant], ["hub-escalations", tenant]);
      onToast({
        tone: "ok",
        title: ticketId ? `Escalated ${rma.id} to Finance (${ticketId})` : `Escalated ${rma.id} to Finance`,
        detail: "Logged in Escalations Hub for Finance credit memo review.",
      });
    } catch (err) {
      onError("Escalate RMA to Finance", err);
    } finally {
      setEscalatingRmaId(null);
    }
  };

  const account = c360?.customer ?? selectedEntry?.data;
  const primaryContact = c360?.contacts.find((ct) => ct.is_primary)
    ?? (account?.email || account?.phone ? { name: account.name, email: account.email, phone: account.phone, role: "" } : null)
    ?? c360?.contacts[0];
  const visits = canReadJobs && account?.id && Array.isArray(jobs.data)
    ? jobs.data.filter((job) => job.visit.customer_id === account.id)
      .sort((a, b) => b.visit.visit_date.localeCompare(a.visit.visit_date))
    : [];
  const detailName = c360?.customer.name ?? selectedEntry?.data.name ?? selectedCustomerId;
  const onHold = Boolean(c360?.credit.credit_hold || c360?.customer.delivery_block || c360?.customer.billing_block);

  return (
    <div data-testid="sales-customers-panel" style={{ display: "flex", flexDirection: "column", gap: "var(--gap-md)" }}>
      {!isLiveServerConnected ? (
        <div className="ops-empty">
          <p className="ops-empty-text">Connect to your company to see its customers.</p>
        </div>
      ) : customers.length === 0 ? (
        <div className="ops-empty">
          <h2 className="ops-empty-title">No customers yet</h2>
          <p className="ops-empty-text">Add the companies you sell to with their terms, credit limit and contacts.</p>
          {canEditCustomers && (
            <div className="ops-empty-actions">
              <button type="button" className="btn btn-primary" data-testid="customers-add-btn" onClick={openAddCustomer}>
                <UserPlus size={13} />
                <span>Add Customer</span>
              </button>
            </div>
          )}
        </div>
      ) : (
      <div className="split-panes customer-split">
        <aside className="card customer-list" aria-label="Customers">
          <div className="customer-list-head">
            {customers.length > 8 ? (
              <label className="table-search" style={{ flex: 1 }}>
                <Search size={13} />
                <input value={search} onChange={(e) => setSearch(e.target.value)} placeholder="Find a customer" aria-label="Find a customer" />
              </label>
            ) : (
              <span className="cell-muted" style={{ fontSize: "var(--text-xs)" }}>
                {countOf(customers.length, "customer")}
              </span>
            )}
            {canEditCustomers && (
              <button type="button" className="btn" data-testid="customers-add-btn" onClick={openAddCustomer}>
                <UserPlus size={13} />
                <span>Add</span>
              </button>
            )}
          </div>
          {filteredCustomers.length === 0 ? (
            <div className="card-body cell-muted">No customers match.</div>
          ) : (
            <ul className="customer-list-items" data-testid="customers-directory-table">
              {filteredCustomers.map((entry) => {
                const c = entry.data;
                const held = c.credit_hold || c.delivery_block || c.billing_block;
                return (
                  <li key={entry.id}>
                    <button
                      type="button"
                      className={`customer-list-item${entry.id === selectedCustomerId ? " selected" : ""}`}
                      data-testid={`customer-row-${entry.id}`}
                      onClick={() => onSelectCustomer(entry.id)}
                    >
                      <span className="cell-focal">{c.name}</span>
                      <span className="cell-muted" style={{ fontSize: "var(--text-xs)" }}>
                        {[c.customer_tier, c.code || entry.id].filter(Boolean).join(" · ")}
                      </span>
                      {held && (
                        <span className="status-signal err" style={{ fontSize: "var(--text-xs)" }}>
                          <span className="dot" />
                          <span>{c.credit_hold ? "Credit hold" : c.delivery_block ? "Delivery block" : "Billing block"}</span>
                        </span>
                      )}
                    </button>
                  </li>
                );
              })}
            </ul>
          )}
        </aside>

      {selectedCustomerId && (
        <section className="customer-detail" data-testid="customer-360-detail">
          <div className="customer-detail-head">
            <div style={{ minWidth: 0 }}>
              <h2 className="customer-detail-name">{detailName}</h2>
              <div className="cell-muted" style={{ fontSize: "var(--text-sm)" }}>
                {[
                  c360?.customer.customer_tier,
                  c360?.customer.price_list_id ? `price list ${c360.customer.price_list_id}` : "",
                  selectedEntry?.data.payment_terms_days != null ? paymentTermsLabel(selectedEntry.data.payment_terms_days) : "",
                  c360?.customer.tax_exempt
                    ? c360.customer.exemption_cert_no
                      ? `tax exempt (${c360.customer.exemption_cert_no})`
                      : "tax exempt, certificate missing"
                    : "",
                ]
                  .filter(Boolean)
                  .join(" · ")}
              </div>
            </div>
            <RowActionMenu
              primary={
                caps.can_write_sales
                  ? { label: "New Order", onClick: () => onCreateOrderForCustomer(selectedCustomerId) }
                  : undefined
              }
              secondary={
                selectedEntry && canEditCustomers
                  ? { label: "Edit", testId: "customer-360-edit-btn", onClick: () => openEditCustomer(selectedEntry) }
                  : undefined
              }
              overflow={[
                { label: "Open receivables", onClick: onOpenBooksReceivables },
                ...(!caps.can_manage_credit_and_blocks && canRequestRelease && onHold
                  ? [
                      {
                        label: "Ask Finance to release",
                        testId: "customer-360-request-release-btn",
                        onClick: () =>
                          onRequestFinanceRelease
                            ? onRequestFinanceRelease(selectedCustomerId, detailName ?? selectedCustomerId)
                            : onToast({ tone: "info", title: `Asked Finance to release ${detailName}` }),
                      },
                    ]
                  : []),
                ...(c360 ? [{ label: "Show details", dividerBefore: true, onClick: inspectCustomer360 }] : []),
              ]}
              menuLabel={`More for ${detailName}`}
            />
          </div>

          {c360 && (
            <dl className="customer-facts">
              <div>
                <dt>Main contact</dt>
                <dd>
                  {primaryContact ? (
                    <>
                      <span>{primaryContact.name}</span>
                      {primaryContact.role && <span className="cell-muted">, {primaryContact.role}</span>}
                      <span className="customer-fact-links">
                        {primaryContact.email && <a href={`mailto:${primaryContact.email}`}>{primaryContact.email}</a>}
                        {primaryContact.phone && <a href={`tel:${primaryContact.phone}`}>{primaryContact.phone}</a>}
                      </span>
                    </>
                  ) : (
                    <span className="cell-muted">None yet</span>
                  )}
                </dd>
              </div>
              <div data-testid="customer-360-credit-card">
                <dt>Credit left</dt>
                <dd>
                  <span
                    className="money"
                    style={{
                      color:
                        c360.credit.credit_hold ||
                        (c360.credit.available_credit && parseDecimal(c360.credit.available_credit) < 0)
                          ? "var(--err-ink)"
                          : undefined,
                    }}
                  >
                    {c360.credit.available_credit ? formatMoney(c360.credit.available_credit) : "No limit"}
                  </span>
                  {c360.credit.limit && <span className="cell-muted"> of {formatMoney(c360.credit.limit)}</span>}
                  {c360.credit.credit_hold && <span style={{ color: "var(--err-ink)" }}> · on credit hold</span>}
                </dd>
              </div>
              <div>
                <dt>Open orders</dt>
                <dd className="money">{formatMoney(c360.credit.open_so_backlog)}</dd>
              </div>
              <div>
                <dt>Owes us</dt>
                <dd className="money">{formatMoney(c360.credit.open_ar)}</dd>
              </div>
            </dl>
          )}

          <div className="subtabs" role="tablist" aria-label="Customer sections">
            {INNER_TABS.map((t) => (
              <button key={t.id} type="button" role="tab" aria-selected={innerTab === t.id} data-testid={`crm-tab-${t.id}`} className={`subtab${innerTab === t.id ? " active" : ""}`} onClick={() => setInnerTab(t.id)}>
                {t.label}
              </button>
            ))}
          </div>

          {innerTab === "overview" &&
            (customer360Query.isLoading ? (
              <p className="cell-muted">Loading {detailName}…</p>
            ) : !c360 ? (
              <p className="cell-muted" role="alert">Couldn’t open this customer in this company.</p>
            ) : (
              <div className="customer-overview">
                {visits.length > 0 && (
                  <section>
                    <h3 className="customer-section-title">Service visits</h3>
                    {visits.map((job) => (
                      <button key={job.visit.visit_id} type="button" className="customer-record-row" onClick={() => {
                        emitNavHints({ "bomcad.work.focusVisitId": job.visit.visit_id });
                        navigate("work.jobs");
                      }}>
                        <span>
                          {job.name}
                          <span className="cell-muted"> · {visitWhen(job.visit)}</span>
                        </span>
                        <span className="cell-muted">{jobStatus(job)}</span>
                      </button>
                    ))}
                  </section>
                )}
                {c360.contacts.length > 0 && (
                  <section data-testid="customer-360-contacts-card">
                    <h3 className="customer-section-title">Contacts</h3>
                    {c360.contacts.map((ct) => (
                      <div key={ct.id} className="capa-action-row">
                        <div style={{ minWidth: 0 }}>
                          <div>
                            {ct.name}
                            {ct.role && <span className="cell-muted">, {ct.role}</span>}
                            {ct.is_primary && <span className="cell-muted"> · main contact</span>}
                          </div>
                          <div className="customer-fact-links">
                            {ct.email && <a href={`mailto:${ct.email}`}>{ct.email}</a>}
                            {ct.phone && <a href={`tel:${ct.phone}`}>{ct.phone}</a>}
                          </div>
                        </div>
                      </div>
                    ))}
                  </section>
                )}

                {c360.orders.length > 0 && (
                  <section>
                    <h3 className="customer-section-title">Orders</h3>
                    {c360.orders.slice(0, 12).map((o) => {
                      const tot = (o.lines ?? []).reduce((sum, l) => sum + parseDecimal(l.qty_ordered) * parseDecimal(l.unit_price), 0);
                      const ordStatusLower = (o.status ?? "confirmed").toLowerCase();
                      const isClosedOrder = ["shipped", "invoiced", "completed", "closed", "cancelled", "canceled"].includes(ordStatusLower);
                      const readiness = readinessByOrder[o.id];
                      const ordCreditLower = (o.credit_status ?? "").toLowerCase();
                      const isBlockedOrder =
                        !isClosedOrder &&
                        (readiness
                          ? !readiness.can_ship || readiness.error_count > 0
                          : ordCreditLower === "blocked" ||
                            Boolean(o.delivery_block?.trim()) ||
                            Boolean(o.billing_block?.trim()) ||
                            Boolean(c360.credit.credit_hold && ordCreditLower !== "released"));
                      return (
                        <button key={o.id} type="button" className="customer-record-row" onClick={() => onOpenOrder(o.id)}>
                          <span>
                            <span className="mono">{o.id}</span>
                            <span className="cell-muted"> · {formatShortDate(o.order_date, true)}</span>
                          </span>
                          <span className="customer-record-right">
                            {!isClosedOrder && readiness?.awaiting_production_until ? (
                              <span className="status-signal warn">
                                <span className="dot" />
                                <span>Awaiting stock · due {formatShortDate(readiness.awaiting_production_until)}</span>
                              </span>
                            ) : isBlockedOrder ? (
                              <span
                                className="status-signal err"
                                data-testid={`c360-order-blocker-${o.id}`}
                                title={readiness?.top_blocker_title ?? undefined}
                              >
                                <span className="dot" />
                                <span>Blocked</span>
                              </span>
                            ) : (
                              <span className="cell-muted">{formatStatusLabel(o.status ?? "confirmed")}</span>
                            )}
                            <span className="money">{formatMoney(tot, o.currency)}</span>
                          </span>
                        </button>
                      );
                    })}
                  </section>
                )}

                {c360.quotes.length > 0 && (
                  <section>
                    <h3 className="customer-section-title">Quotes</h3>
                    {c360.quotes.slice(0, 10).map((q) => (
                      <button key={q.id} type="button" className="customer-record-row" onClick={() => onOpenQuote(q.id)}>
                        <span>
                          {q.title}
                          <span className="cell-muted">
                            {" "}
                            · <span className="mono">{q.id}</span> · {formatShortDate(q.quote_date, true)}
                          </span>
                        </span>
                        <span className="cell-muted">
                          {formatStatusLabel("lifecycle_status" in q && typeof q.lifecycle_status === "string"
                            ? q.lifecycle_status : q.status ?? "draft")}
                        </span>
                      </button>
                    ))}
                  </section>
                )}

                {c360.open_invoices.length > 0 && (
                  <section data-testid="customer-360-open-invoices">
                    <h3 className="customer-section-title">Unpaid invoices</h3>
                    {c360.open_invoices.map((inv, idx) => {
                      const pastDue = Number(inv.days_past_due ?? 0);
                      return (
                        <div key={asStr(inv.invoice_id, String(idx))} className="customer-record-row">
                          <span>
                            <span className="mono">{asStr(inv.invoice_id)}</span>
                            <span className="cell-muted"> · due {formatShortDate(asStr(inv.due_date ?? inv.date), true)}</span>
                          </span>
                          <span className="customer-record-right">
                            {pastDue > 0 && <span style={{ color: "var(--err-ink)" }}>{pastDue} days late</span>}
                            <span className="money">{formatMoney(asStr(inv.open_amount, "0"), asStr(inv.currency, "USD"))}</span>
                          </span>
                        </div>
                      );
                    })}
                  </section>
                )}

                {c360.credit_history.length > 0 && (
                  <section data-testid="customer-360-audit-trail">
                    <h3 className="customer-section-title">Credit and holds</h3>
                    {c360.credit_history.map((ev, idx) => (
                      <div key={asStr(ev.event_id, String(idx))} className="capa-action-row">
                        <div style={{ minWidth: 0 }}>
                          <div>{asStr(ev.summary)}</div>
                          <div className="cell-muted" style={{ fontSize: "var(--text-xs)" }}>
                            {resolveAuditActor(ev)}
                          </div>
                        </div>
                        <span className="cell-muted num" style={{ fontSize: "var(--text-xs)", whiteSpace: "nowrap" }}>
                          {formatEventTime(asStr(ev.occurred_at, ""))}
                        </span>
                      </div>
                    ))}
                  </section>
                )}

                <section>
                  <h3 className="customer-section-title">Addresses</h3>
                  <div style={{ fontSize: "var(--text-sm)" }}>
                    <div>
                      <span className="cell-muted">Bill to </span>
                      {formatAddr(c360.customer.billing_address) || "not on file"}
                    </div>
                    <div>
                      <span className="cell-muted">Ship to </span>
                      {formatAddr(c360.customer.shipping_address) || "not on file"}
                    </div>
                  </div>
                </section>
              </div>
            ))}

          {/* OPPORTUNITIES & FORECAST */}
          {innerTab === "opportunities" && (
            <div className="card-body" data-testid="crm-opportunities-panel" style={{ display: "flex", flexDirection: "column", gap: 14 }}>
              {forecastQuery.data && (
                <div className="kpi-grid">
                  <div className="kpi-card" style={{ cursor: "default" }}><span className="kpi-label">Open Deals</span><span className="kpi-value mono num">{forecastQuery.data.open_count}</span></div>
                  <div className="kpi-card" style={{ cursor: "default" }}><span className="kpi-label">Unweighted Pipeline</span><span className="kpi-value mono money">{formatMoney(forecastQuery.data.total_unweighted)}</span></div>
                  <div className="kpi-card" style={{ cursor: "default" }}><span className="kpi-label">Weighted Forecast</span><span className="kpi-value mono money" style={{ color: "var(--accent-ink)" }}>{formatMoney(forecastQuery.data.total_weighted)}</span></div>
                  <div className="kpi-card" style={{ cursor: "default" }}><span className="kpi-label">Closed Won</span><span className="kpi-value mono money" style={{ color: "var(--status-green)" }}>{formatMoney(forecastQuery.data.closed_won_total)}</span></div>
                </div>
              )}

              {(forecastQuery.data?.by_stage ?? []).length > 0 && (
                <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
                  {(forecastQuery.data?.by_stage ?? []).map((st) => (
                    <span key={st.stage} className="badge badge-neutral">{stageLabel(st.stage)} · {st.count} ({formatMoney(st.weighted_total)})</span>
                  ))}
                </div>
              )}

              <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: 8 }}>
                <div className="segmented" role="group" aria-label="Opportunity scope">
                  <button type="button" className={!oppScopeAll ? "active" : undefined} onClick={() => setOppScopeAll(false)}>This Customer</button>
                  <button type="button" className={oppScopeAll ? "active" : undefined} onClick={() => setOppScopeAll(true)}>All Accounts</button>
                </div>
                {canWriteSales && (
                  <button type="button" className="btn btn-primary" data-testid="crm-new-opp-btn" onClick={() => setNewOppOpen((v) => !v)}>
                    <TrendingUp size={13} /><span>{newOppOpen ? "Cancel" : "New Opportunity"}</span>
                  </button>
                )}
              </div>

              {newOppOpen && canWriteSales && (
                <form onSubmit={(e) => void handleCreateOpp(e)} className="card" style={{ padding: 12, display: "flex", flexDirection: "column", gap: 10 }}>
                  <div className="form-grid">
                    <div className="field"><label htmlFor="opp-title">Deal Title</label><input id="opp-title" className="input" value={oppForm.title} onChange={(e) => setOppForm((p) => ({ ...p, title: e.target.value }))} required placeholder="e.g. Annual Valve Assembly Supply" /></div>
                    <div className="field">
                      <label htmlFor="opp-stage">Stage</label>
                      <select id="opp-stage" className="select" value={oppForm.stage} onChange={(e) => setOppForm((p) => ({ ...p, stage: e.target.value }))}>
                        {OPP_STAGES.map((s) => <option key={s.value} value={s.value}>{s.label}</option>)}
                      </select>
                    </div>
                    <div className="field"><label htmlFor="opp-amount">Amount</label><input id="opp-amount" type="number" step="0.01" min={0} className="input mono num" value={oppForm.amount} onChange={(e) => setOppForm((p) => ({ ...p, amount: e.target.value }))} required placeholder="25000.00" /></div>
                    <div className="field"><label htmlFor="opp-prob">Probability (%)</label><input id="opp-prob" type="number" min={0} max={100} className="input mono num" value={oppForm.prob} onChange={(e) => setOppForm((p) => ({ ...p, prob: e.target.value }))} /></div>
                    <div className="field"><label htmlFor="opp-close">Expected Close Date</label><input id="opp-close" type="date" className="input mono" value={oppForm.closeDate} onChange={(e) => setOppForm((p) => ({ ...p, closeDate: e.target.value }))} /></div>
                    <div className="field"><label htmlFor="opp-next">Next Step</label><input id="opp-next" className="input" value={oppForm.nextStep} onChange={(e) => setOppForm((p) => ({ ...p, nextStep: e.target.value }))} placeholder="Send revised quote" /></div>
                  </div>
                  <div style={{ display: "flex", justifyContent: "flex-end" }}>
                    <button type="submit" className="btn btn-primary" disabled={savingOpp}>{savingOpp ? "Saving…" : "Save Opportunity"}</button>
                  </div>
                </form>
              )}

              <div className="table-wrap">
                <table className="data-table stack-on-phone">
                  <thead><tr><th>Opportunity</th><th>Stage</th><th className="align-right">Amount</th><th className="align-right">Weighted</th><th>Close Date</th><th>Owner</th></tr></thead>
                  <tbody>
                    {(opportunitiesQuery.data?.opportunities ?? []).length === 0 ? (
                      <tr><td colSpan={6} className="cell-muted">No opportunities recorded yet.</td></tr>
                    ) : (
                      (opportunitiesQuery.data?.opportunities ?? []).map((opp) => (
                        <tr key={opp.id} style={{ cursor: "default" }}>
                          <td>
                            <div className="cell-focal">{opp.title}</div>
                            <div className="cell-muted" style={{ fontSize: "11.5px" }}>{opp.id}{opp.customer_name ? ` · ${opp.customer_name}` : ""}{opp.next_step ? ` · Next: ${opp.next_step}` : ""}</div>
                          </td>
                          <td data-label="Stage">
                            {canWriteSales ? (
                              <select className="select inline-select" aria-label={`Stage for ${opp.title}`} value={opp.stage} onChange={(e) => void handlePatchOppStage(opp.id, e.target.value)}>
                                {OPP_STAGES.map((s) => <option key={s.value} value={s.value}>{s.label}</option>)}
                              </select>
                            ) : (
                              <span className="badge badge-neutral">{stageLabel(opp.stage)}</span>
                            )}
                          </td>
                          <td data-label="Amount" className="r num money">{formatMoney(opp.amount, opp.currency || "USD")}</td>
                          <td data-label="Weighted" className="r num money">{formatMoney(opp.weighted_amount ?? (parseDecimal(opp.amount) * opp.probability_pct) / 100, opp.currency || "USD")} <span className="cell-muted" style={{ fontSize: "11px" }}>({opp.probability_pct}%)</span></td>
                          <td data-label="Close Date" className="mono date-cell">{opp.expected_close_date || "—"}</td>
                          <td data-label="Owner">{opp.owner_name || "—"}</td>
                        </tr>
                      ))
                    )}
                  </tbody>
                </table>
              </div>
            </div>
          )}

          {/* ACTIVITIES & FOLLOW-UPS */}
          {innerTab === "activities" && (
            <div className="card-body" data-testid="crm-activities-panel" style={{ display: "flex", flexDirection: "column", gap: 14 }}>
              <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: 8 }}>
                <div style={{ display: "flex", gap: 10, alignItems: "center", flexWrap: "wrap", fontSize: "var(--text-xs)" }}>
                  {activitiesQuery.data?.mailto_href && <a href={activitiesQuery.data.mailto_href} className="btn" style={{ textDecoration: "none" }}><Mail size={12} /><span>{activitiesQuery.data.customer_email || "Email Customer"}</span></a>}
                  {activitiesQuery.data?.tel_href && <a href={activitiesQuery.data.tel_href} className="btn" style={{ textDecoration: "none" }}><Phone size={12} /><span>{activitiesQuery.data.customer_phone || "Call Customer"}</span></a>}
                </div>
                {canWriteSales && (
                  <button type="button" className="btn btn-primary" data-testid="crm-log-activity-btn" onClick={() => setNewActOpen((v) => !v)}>
                    <Plus size={13} /><span>{newActOpen ? "Cancel" : "Log Activity"}</span>
                  </button>
                )}
              </div>

              {newActOpen && canWriteSales && (
                <form onSubmit={(e) => void handleCreateActivity(e)} className="card" style={{ padding: 12, display: "flex", flexDirection: "column", gap: 10 }}>
                  <div className="form-grid">
                    <div className="field">
                      <label htmlFor="act-kind">Activity Type</label>
                      <select id="act-kind" className="select" value={actForm.kind} onChange={(e) => setActForm((p) => ({ ...p, kind: e.target.value }))}>
                        {ACTIVITY_KINDS.map((k) => <option key={k.value} value={k.value}>{k.label}</option>)}
                      </select>
                    </div>
                    <div className="field"><label htmlFor="act-subj">Subject</label><input id="act-subj" className="input" value={actForm.subject} onChange={(e) => setActForm((p) => ({ ...p, subject: e.target.value }))} required placeholder="Q2 Blanket pricing review" /></div>
                    <div className="field"><label htmlFor="act-due">Follow-up Due Date</label><input id="act-due" type="date" className="input mono" value={actForm.dueDate} onChange={(e) => setActForm((p) => ({ ...p, dueDate: e.target.value }))} /></div>
                    <div className="field"><label htmlFor="act-cname">Contact Name</label><input id="act-cname" className="input" value={actForm.contactName} onChange={(e) => setActForm((p) => ({ ...p, contactName: e.target.value }))} placeholder="Buyer name" /></div>
                    <div className="field"><label htmlFor="act-cemail">Contact Email</label><input id="act-cemail" type="email" className="input" value={actForm.contactEmail} onChange={(e) => setActForm((p) => ({ ...p, contactEmail: e.target.value }))} placeholder="buyer@example.com" /></div>
                    <div className="field"><label htmlFor="act-cphone">Contact Phone</label><input id="act-cphone" className="input" value={actForm.contactPhone} onChange={(e) => setActForm((p) => ({ ...p, contactPhone: e.target.value }))} placeholder="+1 555-0100" /></div>
                  </div>
                  <div className="form-grid">
                    <div className="field"><label htmlFor="act-summary">Summary</label><input id="act-summary" className="input" value={actForm.summary} onChange={(e) => setActForm((p) => ({ ...p, summary: e.target.value }))} placeholder="Key takeaways" /></div>
                    <div className="field"><label htmlFor="act-outcome">Outcome</label><input id="act-outcome" className="input" value={actForm.outcome} onChange={(e) => setActForm((p) => ({ ...p, outcome: e.target.value }))} placeholder="e.g. Requested revised quote" /></div>
                  </div>
                  <div style={{ display: "flex", justifyContent: "flex-end" }}>
                    <button type="submit" className="btn btn-primary" disabled={savingAct}>{savingAct ? "Logging…" : "Save Activity"}</button>
                  </div>
                </form>
              )}

              <div className="grid-2">
                <div className="card">
                  <div className="card-header">
                    <h3 className="card-title" style={{ fontSize: "var(--text-sm)" }}><Calendar size={13} /><span>Customer Activity Log</span></h3>
                    <span className="badge badge-neutral mono">{(activitiesQuery.data?.activities ?? []).length}</span>
                  </div>
                  <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 8 }}>
                    {(activitiesQuery.data?.activities ?? []).length === 0 ? (
                      <div className="cell-muted" style={{ fontSize: "var(--text-xs)" }}>No calls, emails, or meetings logged yet.</div>
                    ) : (
                      (activitiesQuery.data?.activities ?? []).map((act) => (
                        <div key={act.id} style={{ padding: "8px 10px", borderRadius: "var(--radius-sm)", border: "1px solid var(--border-hairline)", background: "var(--bg-panel)", fontSize: "var(--text-xs)" }}>
                          <div style={{ display: "flex", justifyContent: "space-between", gap: 6, flexWrap: "wrap" }}>
                            <span><span className="badge badge-neutral" style={{ marginRight: 6 }}>{formatEnumLabel(act.kind)}</span><strong>{act.subject}</strong></span>
                            <span className="cell-muted">{formatEventTime(act.occurred_at || "")}</span>
                          </div>
                          {act.summary && <div style={{ marginTop: 4 }}>{act.summary}</div>}
                          <div style={{ display: "flex", gap: 10, flexWrap: "wrap", marginTop: 4, color: "var(--text-secondary)" }}>
                            {act.mailto_href && <a href={act.mailto_href}><Mail size={10} style={{ verticalAlign: "-1px", marginRight: 3 }} />{act.contact_email || "Email"}</a>}
                            {act.tel_href && <a href={act.tel_href}><Phone size={10} style={{ verticalAlign: "-1px", marginRight: 3 }} />{act.contact_phone || "Call"}</a>}
                            {act.follow_up_due_date && <span className={act.is_overdue ? "badge badge-red" : "badge badge-neutral"}>Due {act.follow_up_due_date}{act.follow_up_completed ? " (Done)" : ""}</span>}
                          </div>
                        </div>
                      ))
                    )}
                  </div>
                </div>

                <div className="card">
                  <div className="card-header">
                    <h3 className="card-title" style={{ fontSize: "var(--text-sm)" }}><CheckCircle2 size={13} /><span>Open Follow-Ups Queue</span></h3>
                    {(followUpsQuery.data?.overdue_count ?? 0) > 0 && <span className="badge badge-red mono">{followUpsQuery.data?.overdue_count} overdue</span>}
                  </div>
                  <div className="table-wrap">
                    <table className="data-table stack-on-phone">
                      <thead><tr><th>Follow-Up</th><th>Due</th><th>Contact</th><th className="align-right">Action</th></tr></thead>
                      <tbody>
                        {(followUpsQuery.data?.follow_ups ?? []).length === 0 ? (
                          <tr><td colSpan={4} className="cell-muted">All scheduled follow-ups are complete.</td></tr>
                        ) : (
                          (followUpsQuery.data?.follow_ups ?? []).map((fu) => (
                            <tr key={fu.id} style={{ cursor: "default" }}>
                              <td>
                                <div className="cell-focal">{fu.subject}</div>
                                <div className="cell-muted" style={{ fontSize: "11px" }}>{fu.customer_name || fu.customer_id}</div>
                              </td>
                              <td data-label="Due"><span className={`badge ${fu.is_overdue ? "badge-red" : "badge-neutral"} mono`}>{fu.follow_up_due_date}</span></td>
                              <td data-label="Contact" style={{ fontSize: "11.5px" }}>
                                <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
                                  {fu.mailto_href && <a href={fu.mailto_href}>Email</a>}
                                  {fu.tel_href && <a href={fu.tel_href}>Call</a>}
                                  {!fu.mailto_href && !fu.tel_href && <span className="cell-muted">—</span>}
                                </div>
                              </td>
                              <td className="r"><RowActionMenu primary={canWriteSales ? { label: "Done", onClick: () => void handleCompleteFollowUp(fu.id) } : undefined} menuLabel={`Actions for follow-up ${fu.id}`} /></td>
                            </tr>
                          ))
                        )}
                      </tbody>
                    </table>
                  </div>
                </div>
              </div>
            </div>
          )}

          {/* SHIP-TO LOCATIONS & ACCOUNT OWNER */}
          {innerTab === "shipto" && (
            <div className="card-body" data-testid="crm-shipto-panel" style={{ display: "flex", flexDirection: "column", gap: 14 }}>
              <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: 10, padding: "10px 12px", borderRadius: "var(--radius-sm)", border: "1px solid var(--border-hairline)", background: "var(--bg-panel)" }}>
                <div>
                  <div className="kpi-label">Assigned Account Owner</div>
                  <div style={{ fontWeight: 600, marginTop: 2 }}>
                    {shipToQuery.data?.account_owner?.owner_name || "Unassigned"}
                    {shipToQuery.data?.account_owner?.owner_email ? ` (${shipToQuery.data.account_owner.owner_email})` : ""}
                  </div>
                </div>
                {canManageOwner && (
                  <div style={{ display: "flex", gap: 6, alignItems: "center" }}>
                    <select className="select" aria-label="Account owner" value={ownerSelect} onChange={(e) => setOwnerSelect(e.target.value)}>
                      <option value="">Select workspace member…</option>
                      {(membersQuery.data?.members ?? []).filter((m) => m.is_active !== false).map((m) => (
                        <option key={m.user_id} value={m.user_id}>{m.display_name || m.email} ({m.email})</option>
                      ))}
                    </select>
                    <button type="button" className="btn btn-primary" disabled={!ownerSelect || savingOwner} onClick={() => void handleAssignOwner()}>
                      {savingOwner ? "Saving…" : "Assign Owner"}
                    </button>
                  </div>
                )}
              </div>

              <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
                <h3 className="card-title" style={{ fontSize: "var(--text-sm)" }}><MapPin size={13} /><span>Ship-To Locations</span></h3>
                {canManageOwner && (
                  <button type="button" className="btn btn-primary" data-testid="crm-add-shipto-btn" onClick={() => setNewShipToOpen((v) => !v)}>
                    <Plus size={13} /><span>{newShipToOpen ? "Cancel" : "Add Ship-To"}</span>
                  </button>
                )}
              </div>

              {newShipToOpen && canManageOwner && (
                <form onSubmit={(e) => void handleCreateShipTo(e)} className="card" style={{ padding: 12, display: "flex", flexDirection: "column", gap: 8 }}>
                  <div className="form-grid">
                    <input className="input" value={stForm.label} onChange={(e) => setStForm((p) => ({ ...p, label: e.target.value }))} required placeholder="Location Label (e.g. Dock B Warehouse)" />
                    <input className="input" value={stForm.recipient} onChange={(e) => setStForm((p) => ({ ...p, recipient: e.target.value }))} placeholder="Recipient / Dock Contact" />
                    <input className="input" value={stForm.phone} onChange={(e) => setStForm((p) => ({ ...p, phone: e.target.value }))} placeholder="Receiving Phone" />
                    <input className="input" value={stForm.street} onChange={(e) => setStForm((p) => ({ ...p, street: e.target.value }))} required placeholder="Street Address" />
                    <input className="input" value={stForm.city} onChange={(e) => setStForm((p) => ({ ...p, city: e.target.value }))} required placeholder="City" />
                    <div style={{ display: "grid", gridTemplateColumns: "70px 1fr 64px", gap: 6 }}>
                      <input className="input mono" value={stForm.state} onChange={(e) => setStForm((p) => ({ ...p, state: e.target.value }))} placeholder="ST" />
                      <input className="input mono" value={stForm.zip} onChange={(e) => setStForm((p) => ({ ...p, zip: e.target.value }))} placeholder="Postal" />
                      <input className="input mono" value={stForm.country} onChange={(e) => setStForm((p) => ({ ...p, country: e.target.value }))} placeholder="US" />
                    </div>
                  </div>
                  <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 8 }}>
                    <input className="input" style={{ flex: 1 }} value={stForm.instr} onChange={(e) => setStForm((p) => ({ ...p, instr: e.target.value }))} placeholder="Delivery instructions (e.g. Liftgate required)" />
                    <label style={{ display: "inline-flex", alignItems: "center", gap: 6, fontSize: "var(--text-xs)" }}>
                      <input type="checkbox" checked={stForm.isDefault} onChange={(e) => setStForm((p) => ({ ...p, isDefault: e.target.checked }))} />
                      <span>Default Ship-To</span>
                    </label>
                    <button type="submit" className="btn btn-primary" disabled={savingShipTo}>{savingShipTo ? "Saving…" : "Save Location"}</button>
                  </div>
                </form>
              )}

              <div className="table-wrap">
                <table className="data-table stack-on-phone">
                  <thead><tr><th>Label</th><th>Address</th><th>Instructions</th><th className="align-right">Actions</th></tr></thead>
                  <tbody>
                    {(shipToQuery.data?.locations ?? []).length === 0 ? (
                      <tr><td colSpan={4} className="cell-muted">No ship-to locations on file.</td></tr>
                    ) : (
                      (shipToQuery.data?.locations ?? []).map((loc) => (
                        <tr key={loc.id} style={{ cursor: "default" }}>
                          <td>
                            <div className="cell-focal">{loc.label} {loc.is_default && <span className="badge badge-teal">Default</span>}</div>
                            {loc.recipient_name && <div className="cell-muted" style={{ fontSize: "11.5px" }}>{loc.recipient_name}{loc.phone ? ` · ${loc.phone}` : ""}</div>}
                          </td>
                          <td data-label="Address">{formatAddr(loc.address)}</td>
                          <td data-label="Instructions" className="cell-muted">{loc.delivery_instructions || "—"}</td>
                          <td className="r">
                            <RowActionMenu
                              overflow={canManageOwner ? [
                                ...(!loc.is_default ? [{
                                  label: "Set as Default",
                                  onClick: () => void bomcadApi.updateCustomerShipTo(tenant, selectedCustomerId, loc.id, { company, label: loc.label, address: loc.address, is_default: true })
                                    .then(() => invalidate(
                                      ["crm-ship-to", tenant, selectedCustomerId],
                                      ["sales-customer-360", tenant],
                                      ["master-customers-cpq", tenant],
                                      ["master-sales-orders", tenant],
                                      ["sales-orders-readiness", tenant],
                                      ["sales-order-diagnostics", tenant],
                                    ))
                                    .then(() => onToast({ tone: "ok", title: `${loc.label} set as default` }))
                                    .catch((err) => onError("Set default ship-to", err)),
                                }] : []),
                                { label: "Delete", tone: "danger" as const, onClick: () => void handleDeleteShipTo(loc.id) },
                              ] : []}
                              menuLabel={`Actions for ${loc.label}`}
                            />
                          </td>
                        </tr>
                      ))
                    )}
                  </tbody>
                </table>
              </div>
            </div>
          )}

          {/* BLANKET POs */}
          {innerTab === "blanket" && (
            <div className="card-body" data-testid="crm-blanket-panel" style={{ display: "flex", flexDirection: "column", gap: 12 }}>
              <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
                <h3 className="card-title" style={{ fontSize: "var(--text-sm)" }}><Package size={13} /><span>Blanket POs &amp; Scheduling Agreements</span></h3>
                {canWriteSales && (
                  <button type="button" className="btn btn-primary" data-testid="crm-new-blanket-btn" onClick={() => setNewBlanketOpen((v) => !v)}>
                    <Plus size={13} /><span>{newBlanketOpen ? "Cancel" : "New Blanket PO"}</span>
                  </button>
                )}
              </div>

              {newBlanketOpen && canWriteSales && (
                <form onSubmit={(e) => void handleCreateBlanket(e)} className="card" style={{ padding: 12, display: "flex", flexDirection: "column", gap: 10 }}>
                  <div className="form-grid">
                    <div className="field">
                      <label htmlFor="blanket-po-num">Blanket PO #</label>
                      <input id="blanket-po-num" className="input mono" value={bForm.poNum} onChange={(e) => setBForm((p) => ({ ...p, poNum: e.target.value }))} required placeholder="e.g. BPO-2026-01" />
                    </div>
                    <div className="field">
                      <label htmlFor="blanket-from">Valid From</label>
                      <input id="blanket-from" type="date" className="input mono" value={bForm.from} onChange={(e) => setBForm((p) => ({ ...p, from: e.target.value }))} required />
                    </div>
                    <div className="field">
                      <label htmlFor="blanket-until">Valid Until</label>
                      <input id="blanket-until" type="date" className="input mono" value={bForm.until} onChange={(e) => setBForm((p) => ({ ...p, until: e.target.value }))} required />
                    </div>
                  </div>
                  <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                    <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
                      <span style={{ fontSize: "var(--text-xs)", fontWeight: 600, color: "var(--text-secondary)" }}>Agreement Lines</span>
                      <button
                        type="button"
                        className="btn"
                        style={{ fontSize: "var(--text-xs)", padding: "2px 8px" }}
                        onClick={() => setBLines((prev) => [...prev, { key: `bl-${Date.now()}-${prev.length}`, itemId: "", desc: "", qty: "50", price: "50.00" }])}
                      >
                        <Plus size={11} /><span>Add Line</span>
                      </button>
                    </div>
                    {bLines.map((line, idx) => (
                      <div key={line.key} style={{ display: "grid", gridTemplateColumns: "1.4fr 1.2fr 90px 100px 32px", gap: 6, alignItems: "center" }}>
                        {catalogItems.length > 0 ? (
                          <select
                            className="select"
                            data-testid={`blanket-item-select-${idx}`}
                            aria-label={`Blanket line ${idx + 1} item`}
                            value={line.itemId}
                            required
                            onChange={(e) => {
                              const nextId = e.target.value;
                              const matched = catalogItems.find((it) => (it.data.id || it.id) === nextId);
                              setBLines((prev) =>
                                prev.map((r) =>
                                  r.key === line.key
                                    ? {
                                        ...r,
                                        itemId: nextId,
                                        desc: matched ? matched.data.name || matched.data.description || "" : r.desc,
                                        price:
                                          matched && parseDecimal(matched.data.default_sell_price) > 0
                                            ? parseDecimal(matched.data.default_sell_price).toFixed(2)
                                            : r.price,
                                      }
                                    : r,
                                ),
                              );
                            }}
                          >
                            <option value="">Select catalog part…</option>
                            {catalogItems.map((it) => (
                              <option key={it.id} value={it.data.id || it.id}>
                                {it.data.sku || it.id} — {it.data.name}
                              </option>
                            ))}
                          </select>
                        ) : (
                          <input
                            className="input mono"
                            data-testid={`blanket-item-input-${idx}`}
                            value={line.itemId}
                            onChange={(e) => setBLines((prev) => prev.map((r) => (r.key === line.key ? { ...r, itemId: e.target.value } : r)))}
                            required
                            placeholder="Item ID / SKU"
                          />
                        )}
                        <input
                          className="input"
                          value={line.desc}
                          onChange={(e) => setBLines((prev) => prev.map((r) => (r.key === line.key ? { ...r, desc: e.target.value } : r)))}
                          placeholder="Description (optional)"
                        />
                        <input
                          type="number"
                          min={1}
                          className="input mono num"
                          value={line.qty}
                          onChange={(e) => setBLines((prev) => prev.map((r) => (r.key === line.key ? { ...r, qty: e.target.value } : r)))}
                          required
                          placeholder="Qty"
                          aria-label={`Blanket line ${idx + 1} agreed qty`}
                        />
                        <input
                          type="number"
                          step="0.01"
                          min={0}
                          className="input mono num"
                          value={line.price}
                          onChange={(e) => setBLines((prev) => prev.map((r) => (r.key === line.key ? { ...r, price: e.target.value } : r)))}
                          required
                          placeholder="Unit Price"
                          aria-label={`Blanket line ${idx + 1} unit price`}
                        />
                        <button
                          type="button"
                          className="btn btn-icon btn-ghost"
                          disabled={bLines.length <= 1}
                          onClick={() => setBLines((prev) => prev.filter((r) => r.key !== line.key))}
                          aria-label={`Remove blanket line ${idx + 1}`}
                        >
                          <Trash2 size={12} />
                        </button>
                      </div>
                    ))}
                  </div>
                  <div style={{ display: "flex", justifyContent: "flex-end" }}>
                    <button type="submit" className="btn btn-primary" disabled={savingBlanket}>{savingBlanket ? "Saving…" : "Create Blanket PO"}</button>
                  </div>
                </form>
              )}

              {releaseTarget && (
                <form
                  onSubmit={(e) => void handleReleaseBlanket(e)}
                  data-testid="blanket-release-form"
                  className="card"
                  style={{ padding: 12, display: "flex", flexDirection: "column", gap: 10, background: "var(--bg-panel)" }}
                >
                  <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: 8 }}>
                    <div>
                      <strong className="mono">Release from {releaseTarget.blanket_po_number}</strong>
                      <span className="cell-muted" style={{ fontSize: "var(--text-xs)", marginLeft: 8 }}>
                        Window {releaseTarget.valid_from} → {releaseTarget.valid_until} · Set qty to 0 to skip a line
                      </span>
                    </div>
                    <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                      <label htmlFor="blanket-release-date" style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>Ship Date</label>
                      <input
                        id="blanket-release-date"
                        type="date"
                        className="input mono"
                        style={{ width: 150 }}
                        min={releaseTarget.valid_from}
                        max={releaseTarget.valid_until}
                        value={releaseDate}
                        onChange={(e) => setReleaseDate(e.target.value)}
                        required
                      />
                    </div>
                  </div>
                  <div className="table-wrap">
                    <table className="data-table stack-on-phone">
                      <thead>
                        <tr>
                          <th style={{ width: 54 }}>Line</th>
                          <th>Part</th>
                          <th>Description</th>
                          <th className="align-right" style={{ width: 96 }}>Remaining</th>
                          <th className="align-right" style={{ width: 120 }}>Release Qty</th>
                        </tr>
                      </thead>
                      <tbody>
                        {releaseTarget.lines.map((line) => {
                          const rem = parseDecimal(line.remaining_qty);
                          return (
                            <tr key={line.line_no} style={{ cursor: "default" }}>
                              <td className="mono">{line.line_no}</td>
                              <td data-label="Part" className="mono" style={{ fontWeight: 600 }}>{line.item_id}</td>
                              <td data-label="Description">{line.description || "—"}</td>
                              <td data-label="Remaining" className="r mono num">{line.remaining_qty}</td>
                              <td data-label="Release Qty" className="r">
                                <input
                                  type="number"
                                  min={0}
                                  max={rem}
                                  step="any"
                                  disabled={rem <= 0}
                                  data-testid={`blanket-release-qty-${line.line_no}`}
                                  className="input mono num"
                                  style={{ width: 96 }}
                                  value={releaseLineQtys[line.line_no] ?? "0"}
                                  onChange={(e) =>
                                    setReleaseLineQtys((prev) => ({
                                      ...prev,
                                      [line.line_no]: e.target.value,
                                    }))
                                  }
                                  aria-label={`Release quantity for ${line.item_id}`}
                                />
                              </td>
                            </tr>
                          );
                        })}
                      </tbody>
                    </table>
                  </div>
                  <div style={{ display: "flex", justifyContent: "flex-end", gap: 8 }}>
                    <button type="button" className="btn" onClick={() => setReleaseTarget(null)}>Cancel</button>
                    <button type="submit" className="btn btn-primary" data-testid="blanket-release-submit-btn" disabled={releasingBlanket}>
                      {releasingBlanket ? "Releasing…" : "Create Release SO"}
                    </button>
                  </div>
                </form>
              )}

              <div className="table-wrap">
                <table className="data-table stack-on-phone">
                  <thead><tr><th>Blanket PO</th><th>Valid Window</th><th className="align-right">Released / Agreed</th><th className="align-right">Remaining Value</th><th>Status</th><th className="align-right">Actions</th></tr></thead>
                  <tbody>
                    {customerBlankets.length === 0 ? (
                      <tr><td colSpan={6} className="cell-muted">No blanket POs for this customer yet.</td></tr>
                    ) : (
                      customerBlankets.map((b) => (
                        <tr key={b.id} style={{ cursor: "default" }}>
                          <td>
                            <div className="cell-focal mono">{b.blanket_po_number}</div>
                            <div className="cell-muted" style={{ fontSize: "11.5px" }}>{b.id} · {countOf(b.release_count, "release")}</div>
                          </td>
                          <td data-label="Valid Window" className="mono date-cell">{b.valid_from} → {b.valid_until}</td>
                          <td data-label="Released / Agreed" className="r mono num">{b.released_qty} / {b.agreed_qty}</td>
                          <td data-label="Remaining Value" className="r num money">{formatMoney(b.remaining_value, b.currency)}</td>
                          <td data-label="Status"><span className="status-signal neutral"><span className="dot" /><span>{formatStatusLabel(b.status)}</span></span></td>
                          <td className="r">
                            <RowActionMenu
                              primary={canWriteSales && parseDecimal(b.remaining_qty) > 0 ? { label: "Release", onClick: () => openReleaseBlanket(b) } : undefined}
                              menuLabel={`Actions for ${b.blanket_po_number}`}
                            />
                          </td>
                        </tr>
                      ))
                    )}
                  </tbody>
                </table>
              </div>
            </div>
          )}

          {/* RMAs & RETURNS */}
          {innerTab === "rmas" && (
            <div className="card-body" data-testid="crm-rmas-panel" style={{ display: "flex", flexDirection: "column", gap: 12 }}>
              <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
                <h3 className="card-title" style={{ fontSize: "var(--text-sm)" }}><RotateCcw size={13} /><span>RMAs, Return Receipts &amp; Credit Memos</span></h3>
                {canCreateRma && (
                  <button type="button" className="btn btn-primary" data-testid="crm-new-rma-btn" onClick={() => setNewRmaOpen((v) => !v)}>
                    <Plus size={13} /><span>{newRmaOpen ? "Cancel" : "Authorize RMA"}</span>
                  </button>
                )}
              </div>

              {newRmaOpen && canCreateRma && (
                <form onSubmit={(e) => void handleCreateRma(e)} className="card" style={{ padding: 12, display: "flex", flexDirection: "column", gap: 8 }}>
                  <div className="form-grid">
                    <div className="field">
                      <label htmlFor="rma-so-select">Linked Sales Order</label>
                      <select
                        id="rma-so-select"
                        data-testid="rma-so-select"
                        className="select"
                        value={rmaForm.soId}
                        onChange={(e) => {
                          const nextSoId = e.target.value;
                          const matchedSo = customerOrders.find((o) => o.id === nextSoId);
                          const firstLine = matchedSo?.lines?.[0];
                          setRmaForm((p) => ({
                            ...p,
                            soId: nextSoId,
                            itemId: firstLine?.item_id ?? p.itemId,
                            qty: firstLine?.qty_ordered ?? p.qty,
                            price: firstLine?.unit_price ? parseDecimal(firstLine.unit_price).toFixed(2) : p.price,
                          }));
                        }}
                      >
                        <option value="">Standalone RMA (No Sales Order)</option>
                        {customerOrders.map((o) => (
                          <option key={o.id} value={o.id}>
                            {o.id} · {o.order_date} · {formatStatusLabel(o.status ?? "confirmed")}
                            {o.customer_po ? ` · PO ${o.customer_po}` : ""}
                          </option>
                        ))}
                      </select>
                    </div>
                    <div className="field">
                      <label htmlFor="rma-item-select">Return Item / Part</label>
                      {catalogItems.length > 0 || (selectedRmaOrder?.lines?.length ?? 0) > 0 ? (
                        <select
                          id="rma-item-select"
                          data-testid="rma-item-select"
                          className="select"
                          value={rmaForm.itemId}
                          required
                          onChange={(e) => {
                            const nextItem = e.target.value;
                            const soLine = selectedRmaOrder?.lines?.find((l) => l.item_id === nextItem);
                            const catItem = catalogItems.find((it) => (it.data.id || it.id) === nextItem);
                            const nextPrice = soLine?.unit_price
                              ? parseDecimal(soLine.unit_price).toFixed(2)
                              : catItem && parseDecimal(catItem.data.default_sell_price) > 0
                                ? parseDecimal(catItem.data.default_sell_price).toFixed(2)
                                : rmaForm.price;
                            setRmaForm((p) => ({
                              ...p,
                              itemId: nextItem,
                              qty: soLine?.qty_ordered ?? p.qty,
                              price: nextPrice,
                            }));
                          }}
                        >
                          <option value="">Select part to return…</option>
                          {selectedRmaOrder && (selectedRmaOrder.lines ?? []).length > 0 && (
                            <optgroup label={`Lines on ${selectedRmaOrder.id}`}>
                              {selectedRmaOrder.lines.map((l) => (
                                <option key={`so-${l.line_no}-${l.item_id}`} value={l.item_id}>
                                  {l.item_id} — {l.description} ({l.qty_ordered} @ {formatMoney(l.unit_price, selectedRmaOrder.currency)})
                                </option>
                              ))}
                            </optgroup>
                          )}
                          {catalogItems.length > 0 && (
                            <optgroup label="Catalog Parts">
                              {catalogItems.map((it) => (
                                <option key={it.id} value={it.data.id || it.id}>
                                  {it.data.sku || it.id} — {it.data.name}
                                </option>
                              ))}
                            </optgroup>
                          )}
                        </select>
                      ) : (
                        <input
                          id="rma-item-select"
                          className="input mono"
                          value={rmaForm.itemId}
                          onChange={(e) => setRmaForm((p) => ({ ...p, itemId: e.target.value }))}
                          required
                          placeholder="Item ID / SKU"
                        />
                      )}
                    </div>
                    <div className="field">
                      <label htmlFor="rma-reason">Return Reason</label>
                      <input id="rma-reason" className="input" value={rmaForm.reason} onChange={(e) => setRmaForm((p) => ({ ...p, reason: e.target.value }))} required placeholder="e.g. Damaged in transit" />
                    </div>
                    <div className="field">
                      <label htmlFor="rma-qty">Qty · Unit Price · Disposition</label>
                      <div style={{ display: "grid", gridTemplateColumns: "80px 1fr 120px", gap: 6 }}>
                        <input id="rma-qty" type="number" min={1} className="input mono num" value={rmaForm.qty} onChange={(e) => setRmaForm((p) => ({ ...p, qty: e.target.value }))} required placeholder="Qty" />
                        <input type="number" step="0.01" min={0} className="input mono num" value={rmaForm.price} onChange={(e) => setRmaForm((p) => ({ ...p, price: e.target.value }))} placeholder="Unit Price" aria-label="RMA unit price" />
                        <select className="select" value={rmaForm.disposition} onChange={(e) => setRmaForm((p) => ({ ...p, disposition: e.target.value }))} aria-label="RMA disposition">
                          <option value="quarantine">Quarantine</option><option value="restock">Restock</option><option value="scrap">Scrap</option>
                        </select>
                      </div>
                    </div>
                  </div>
                  <div style={{ display: "flex", justifyContent: "flex-end" }}>
                    <button type="submit" className="btn btn-primary" disabled={savingRma}>{savingRma ? "Creating…" : "Authorize RMA"}</button>
                  </div>
                </form>
              )}

              {receiveTarget && (
                <form onSubmit={(e) => void handleReceiveRma(e)} className="card" style={{ padding: 12, display: "flex", gap: 8, alignItems: "center", flexWrap: "wrap", background: "var(--bg-panel)" }}>
                  <strong className="mono">Receive {receiveTarget.id}</strong>
                  <select className="select" style={{ width: 150 }} value={receiveBucket} onChange={(e) => { const b = e.target.value as "quarantine" | "unrestricted"; setReceiveBucket(b); setReceiveSloc(b === "quarantine" ? "RMA-QUAR" : "WH-MAIN"); }}>
                    <option value="quarantine">Quarantine Stock</option><option value="unrestricted">Unrestricted Stock</option>
                  </select>
                  <input className="input mono" style={{ width: 120 }} value={receiveSloc} onChange={(e) => setReceiveSloc(e.target.value)} placeholder="Storage loc" />
                  <input className="input" style={{ flex: 1, minWidth: 160 }} value={receiveNotes} onChange={(e) => setReceiveNotes(e.target.value)} placeholder="Inspection notes" />
                  <button type="submit" className="btn btn-primary" disabled={receivingRma}>{receivingRma ? "Posting…" : "Post Return Receipt"}</button>
                  <button type="button" className="btn" onClick={() => setReceiveTarget(null)}>Cancel</button>
                </form>
              )}

              <div className="table-wrap">
                <table className="data-table stack-on-phone">
                  <thead><tr><th>RMA #</th><th>Reason &amp; Order</th><th className="align-right">Authorized</th><th>Status</th><th>Credit Memo</th><th className="align-right">Actions</th></tr></thead>
                  <tbody>
                    {customerRmas.length === 0 ? (
                      <tr><td colSpan={6} className="cell-muted">No RMAs on file for this customer.</td></tr>
                    ) : (
                      customerRmas.map((r) => {
                        const hasRemaining = r.lines.some((l) => parseDecimal(l.qty_remaining) > 0);
                        const statusLower = (r.status ?? "").toLowerCase();
                        const isReceivedOrInspected =
                          statusLower === "received" ||
                          statusLower === "partially_received" ||
                          statusLower === "inspected" ||
                          r.lines.some((l) => parseDecimal(l.qty_received ?? "0") > 0);
                        const canOfferCredit = canCreditRma && !r.credit_memo_id && statusLower !== "closed";
                        const canOfferEscalate = !canCreditRma && canRequestRelease && !r.credit_memo_id && statusLower !== "closed";
                        const showReceivePrimary =
                          canReceiveRma && hasRemaining && statusLower !== "credited" && statusLower !== "closed";
                        const creditAction = {
                          label: creditingRmaId === r.id ? "Issuing…" : "Issue Credit Memo",
                          disabled: creditingRmaId === r.id || !isReceivedOrInspected,
                          title: !isReceivedOrInspected
                            ? "Receive RMA return before issuing credit"
                            : "Issue AR credit memo for received return",
                          testId: `rma-credit-btn-${r.id}`,
                          onClick: () => void handleIssueRmaCredit(r),
                        };
                        const escalateAction = {
                          label: escalatingRmaId === r.id ? "Escalating…" : "Escalate to Finance",
                          disabled: escalatingRmaId === r.id,
                          title: !isReceivedOrInspected
                            ? "Receive RMA return before issuing credit; escalates request to Finance"
                            : "Create a Finance escalation to issue an AR credit memo",
                          testId: `rma-escalate-finance-btn-${r.id}`,
                          onClick: () => void handleEscalateRmaToFinance(r),
                        };
                        return (
                          <tr key={r.id} style={{ cursor: "default" }}>
                            <td className="mono" style={{ fontWeight: 700 }}>{r.id}</td>
                            <td data-label="Reason & Order">
                              <div>{r.reason}</div>
                              <div className="cell-muted mono" style={{ fontSize: "11px" }}>{r.sales_order_id ? `SO ${r.sales_order_id}` : "Standalone"} · Plant {r.plant_id}</div>
                            </td>
                            <td data-label="Authorized" className="r num money">{formatMoney(r.authorized_total, r.currency)}</td>
                            <td data-label="Status"><span className="status-signal neutral"><span className="dot" /><span>{formatStatusLabel(r.status)}</span></span></td>
                            <td data-label="Credit Memo" className="mono" style={{ fontSize: "11.5px" }}>
                              {r.credit_memo_id ? (
                                r.credit_memo_id
                              ) : !isReceivedOrInspected && statusLower !== "closed" ? (
                                <span className="cell-muted" style={{ fontFamily: "inherit" }}>
                                  Receive RMA return before issuing credit
                                </span>
                              ) : (
                                "—"
                              )}
                            </td>
                            <td className="r">
                              <RowActionMenu
                                primary={
                                  showReceivePrimary
                                    ? { label: "Receive", onClick: () => setReceiveTarget(r) }
                                    : canOfferCredit
                                      ? creditAction
                                      : canOfferEscalate
                                        ? escalateAction
                                        : undefined
                                }
                                overflow={[
                                  ...(showReceivePrimary && canOfferCredit ? [creditAction] : []),
                                  ...(showReceivePrimary && canOfferEscalate ? [escalateAction] : []),
                                  ...(r.sales_order_id ? [{ label: `Open Order ${r.sales_order_id}`, onClick: () => onOpenOrder(r.sales_order_id!) }] : []),
                                ]}
                                menuLabel={`Actions for RMA ${r.id}`}
                              />
                            </td>
                          </tr>
                        );
                      })
                    )}
                  </tbody>
                </table>
              </div>
            </div>
          )}
        </section>
      )}
      </div>
      )}

      {/* B2B Add / Edit Customer Modal */}
      <DrawerModal
        open={editorOpen} onClose={() => setEditorOpen(false)} variant="modal" width="xl" testId="customer-editor-modal"
        title={editingEntry ? `Edit Customer — ${editingEntry.data.name}` : "Add New Customer"}
        subtitle="Terms, credit, tax exemption, prices, addresses and contacts."
        footer={
          <div style={{ display: "flex", justifyContent: "flex-end", gap: 8 }}>
            <button type="button" className="btn" onClick={() => setEditorOpen(false)}>Cancel</button>
            <button type="submit" form="customer-editor-form" className="btn btn-primary" data-testid="customer-editor-save-btn" disabled={savingCustomer}>
              <Save size={13} /><span>{savingCustomer ? "Saving…" : editingEntry ? "Save Customer" : "Create Customer"}</span>
            </button>
          </div>
        }
      >
        <form id="customer-editor-form" onSubmit={(e) => void handleSaveCustomer(e)} style={{ display: "flex", flexDirection: "column", gap: "var(--gap-md)" }}>
          <div className="form-grid">
            <div className="field"><label htmlFor="cust-ed-id">Customer ID</label><input id="cust-ed-id" data-testid="customer-editor-id" className="input mono" value={cForm.id} readOnly={Boolean(editingEntry)} onChange={(e) => setCForm((p) => ({ ...p, id: e.target.value }))} required /></div>
            <div className="field"><label htmlFor="cust-ed-code">Account Code</label><input id="cust-ed-code" className="input mono" value={cForm.code} onChange={(e) => setCForm((p) => ({ ...p, code: e.target.value }))} /></div>
            <div className="field"><label htmlFor="cust-ed-name">Company / Legal Name</label><input id="cust-ed-name" data-testid="customer-editor-name" className="input" value={cForm.name} onChange={(e) => setCForm((p) => ({ ...p, name: e.target.value }))} required /></div>
            <div className="field"><label htmlFor="cust-ed-email">Primary Email</label><input id="cust-ed-email" type="email" className="input" value={cForm.email} onChange={(e) => setCForm((p) => ({ ...p, email: e.target.value }))} /></div>
            <div className="field"><label htmlFor="cust-ed-phone">Phone</label><input id="cust-ed-phone" className="input" value={cForm.phone} onChange={(e) => setCForm((p) => ({ ...p, phone: e.target.value }))} /></div>
            <div className="field"><label htmlFor="cust-ed-terms">Payment Terms (Days)</label><input id="cust-ed-terms" type="number" min={0} max={365} required className="input mono num" value={cForm.terms} onChange={(e) => setCForm((p) => ({ ...p, terms: e.target.value }))} /></div>
            <div className="field">
              <label htmlFor="cust-ed-tier">Customer Tier</label>
              <select id="cust-ed-tier" data-testid="customer-editor-tier" className="select" value={cForm.tier || "Standard"} onChange={(e) => setCForm((p) => ({ ...p, tier: e.target.value }))}>
                {CUSTOMER_TIER_OPTIONS.map((opt) => <option key={opt.value} value={opt.value}>{opt.label}</option>)}
                {cForm.tier && !CUSTOMER_TIER_OPTIONS.some((opt) => opt.value === cForm.tier) && <option value={cForm.tier}>{cForm.tier}</option>}
              </select>
            </div>
            <div className="field">
              <label htmlFor="cust-ed-pl">Assigned Price List</label>
              <select id="cust-ed-pl" data-testid="customer-editor-price-list" className="select" value={cForm.priceListId} onChange={(e) => setCForm((p) => ({ ...p, priceListId: e.target.value }))}>
                <option value="">Default pricing</option>
                {(priceListsQuery.data?.price_lists ?? []).map((pl) => <option key={pl.id} value={pl.id}>{pl.name} ({pl.id})</option>)}
                {cForm.priceListId && !(priceListsQuery.data?.price_lists ?? []).some((pl) => pl.id === cForm.priceListId) && <option value={cForm.priceListId}>{cForm.priceListId}</option>}
              </select>
            </div>
          </div>

          <div className="card">
            <div className="card-header">
              <h3 className="card-title" style={{ fontSize: "var(--text-sm)" }}><CreditCard size={13} /><span>Credit, Account Holds &amp; Tax Exemption</span></h3>
              {!caps.can_manage_credit_and_blocks && <span className="cell-muted" style={{ fontSize: "11.5px" }}>Credit &amp; holds managed by Finance</span>}
            </div>
            <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 12 }}>
              {caps.can_manage_credit_and_blocks ? (
                <div className="form-grid">
                  <div className="field"><label htmlFor="cust-ed-limit">Credit Limit</label><input id="cust-ed-limit" data-testid="customer-editor-credit-limit" type="number" step="0.01" min={0} className="input mono num" value={cForm.creditLimit} onChange={(e) => setCForm((p) => ({ ...p, creditLimit: e.target.value }))} placeholder="Leave blank for no credit limit" /></div>
                  <div className="field"><label htmlFor="cust-ed-del-block">Account Delivery Block</label><input id="cust-ed-del-block" data-testid="customer-editor-delivery-block" className="input" value={cForm.deliveryBlock} onChange={(e) => setCForm((p) => ({ ...p, deliveryBlock: e.target.value }))} placeholder="None" /></div>
                  <div className="field"><label htmlFor="cust-ed-bill-block">Account Billing Block</label><input id="cust-ed-bill-block" data-testid="customer-editor-billing-block" className="input" value={cForm.billingBlock} onChange={(e) => setCForm((p) => ({ ...p, billingBlock: e.target.value }))} placeholder="None" /></div>
                  <div className="field">
                    <label style={{ display: "inline-flex", alignItems: "center", gap: 8, paddingTop: 22 }}>
                      <input type="checkbox" data-testid="customer-editor-credit-hold" checked={cForm.creditHold} onChange={(e) => setCForm((p) => ({ ...p, creditHold: e.target.checked }))} />
                      <span>Account on Credit Hold</span>
                    </label>
                  </div>
                </div>
              ) : (
                <div className={`issue-row${cForm.creditHold || cForm.deliveryBlock || cForm.billingBlock ? "" : " warn"}`} data-testid="customer-editor-credit-readonly">
                  <div className="issue-head">
                    <span>Credit Limit: {cForm.creditLimit ? formatMoney(cForm.creditLimit) : "No limit"} · {cForm.creditHold ? "On Credit Hold" : "Active"}</span>
                    <span className="issue-tag">Read-Only</span>
                  </div>
                  <div className="issue-desc">Delivery Block: {cForm.deliveryBlock || "None"} · Billing Block: {cForm.billingBlock || "None"}</div>
                  {canRequestRelease && (cForm.creditHold || cForm.deliveryBlock || cForm.billingBlock) && (
                    <div className="issue-acts">
                      <button type="button" className="btn-link" data-testid="customer-request-finance-release-btn" onClick={() => {
                        setEditorOpen(false);
                        if (onRequestFinanceRelease && editingEntry) onRequestFinanceRelease(editingEntry.id, cForm.name || editingEntry.id);
                        else onToast({ tone: "info", title: `Finance release requested for ${cForm.name || cForm.id}` });
                      }}>Request Finance Release →</button>
                    </div>
                  )}
                </div>
              )}

              <div className="form-grid">
                <div className="field"><label htmlFor="cust-ed-cert">Tax Exemption Certificate #</label><input id="cust-ed-cert" data-testid="customer-editor-exemption-cert" className="input mono" value={cForm.exemptionCert} onChange={(e) => setCForm((p) => ({ ...p, exemptionCert: e.target.value }))} placeholder="Required if tax-exempt" /></div>
                <div className="field">
                  <label style={{ display: "inline-flex", alignItems: "center", gap: 8, paddingTop: 22 }}>
                    <input type="checkbox" data-testid="customer-editor-tax-exempt" checked={cForm.taxExempt} onChange={(e) => setCForm((p) => ({ ...p, taxExempt: e.target.checked }))} />
                    <span>Tax Exempt Customer</span>
                  </label>
                </div>
              </div>
            </div>
          </div>

          <div className="grid-2">
            <div className="card">
              <div className="card-header"><span className="card-title" style={{ fontSize: "var(--text-sm)" }}>Billing Address</span></div>
              <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                <input className="input" value={cBillingAddr.street} onChange={(e) => setCBillingAddr((p) => ({ ...p, street: e.target.value }))} placeholder="Street" />
                <div style={{ display: "grid", gridTemplateColumns: "1fr 68px 88px 58px", gap: 6 }}>
                  <input className="input" value={cBillingAddr.city} onChange={(e) => setCBillingAddr((p) => ({ ...p, city: e.target.value }))} placeholder="City" />
                  <input className="input mono" value={cBillingAddr.state} onChange={(e) => setCBillingAddr((p) => ({ ...p, state: e.target.value }))} placeholder="State" />
                  <input className="input mono" value={cBillingAddr.postal_code} onChange={(e) => setCBillingAddr((p) => ({ ...p, postal_code: e.target.value }))} placeholder="Postal" />
                  <input className="input mono" value={cBillingAddr.country_iso2} onChange={(e) => setCBillingAddr((p) => ({ ...p, country_iso2: e.target.value }))} placeholder="US" />
                </div>
              </div>
            </div>

            <div className="card">
              <div className="card-header">
                <span className="card-title" style={{ fontSize: "var(--text-sm)" }}>Shipping Address</span>
                <button type="button" className="btn btn-ghost" style={{ fontSize: "var(--text-xs)", padding: "2px 6px" }} onClick={() => setCShippingAddr({ ...cBillingAddr })}><Copy size={11} /><span>Copy Bill-To</span></button>
              </div>
              <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                <input className="input" value={cShippingAddr.street} onChange={(e) => setCShippingAddr((p) => ({ ...p, street: e.target.value }))} placeholder="Street" />
                <div style={{ display: "grid", gridTemplateColumns: "1fr 68px 88px 58px", gap: 6 }}>
                  <input className="input" value={cShippingAddr.city} onChange={(e) => setCShippingAddr((p) => ({ ...p, city: e.target.value }))} placeholder="City" />
                  <input className="input mono" value={cShippingAddr.state} onChange={(e) => setCShippingAddr((p) => ({ ...p, state: e.target.value }))} placeholder="State" />
                  <input className="input mono" value={cShippingAddr.postal_code} onChange={(e) => setCShippingAddr((p) => ({ ...p, postal_code: e.target.value }))} placeholder="Postal" />
                  <input className="input mono" value={cShippingAddr.country_iso2} onChange={(e) => setCShippingAddr((p) => ({ ...p, country_iso2: e.target.value }))} placeholder="US" />
                </div>
              </div>
            </div>
          </div>

          <div className="card">
            <div className="card-header">
              <h3 className="card-title" style={{ fontSize: "var(--text-sm)" }}><Users size={13} /><span>Contacts ({cContacts.length})</span></h3>
              <button type="button" className="btn" data-testid="customer-editor-add-contact-btn" style={{ fontSize: "var(--text-xs)", padding: "2px 8px" }} onClick={() => setCContacts((prev) => [...prev, { key: `ct-${Date.now()}-${prev.length}`, id: `CONT-${prev.length + 1}`, name: "", role: "", email: "", phone: "", is_primary: prev.length === 0 }])}>
                <Plus size={11} /><span>Add Contact</span>
              </button>
            </div>
            <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 8 }}>
              {cContacts.length === 0 ? (
                <div style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>Click Add Contact to store buyer, engineering, receiving, or AP contacts.</div>
              ) : (
                cContacts.map((ct) => (
                  <div key={ct.key} style={{ display: "grid", gridTemplateColumns: "1.2fr 0.9fr 1.3fr 1fr auto 34px", gap: 6, alignItems: "center" }}>
                    <input className="input" value={ct.name} onChange={(e) => setCContacts((p) => p.map((r) => (r.key === ct.key ? { ...r, name: e.target.value } : r)))} placeholder="Full name" />
                    <input className="input" value={ct.role} onChange={(e) => setCContacts((p) => p.map((r) => (r.key === ct.key ? { ...r, role: e.target.value } : r)))} placeholder="Role (Buyer, AP)" />
                    <input className="input" value={ct.email} onChange={(e) => setCContacts((p) => p.map((r) => (r.key === ct.key ? { ...r, email: e.target.value } : r)))} placeholder="Email" />
                    <input className="input" value={ct.phone} onChange={(e) => setCContacts((p) => p.map((r) => (r.key === ct.key ? { ...r, phone: e.target.value } : r)))} placeholder="Phone" />
                    <label style={{ display: "inline-flex", alignItems: "center", gap: 4, fontSize: "var(--text-xs)" }}>
                      <input type="checkbox" checked={ct.is_primary} onChange={(e) => setCContacts((p) => p.map((r) => ({ ...r, is_primary: r.key === ct.key ? e.target.checked : false })))} />
                      <span>Primary</span>
                    </label>
                    <button type="button" className="btn btn-icon btn-ghost" onClick={() => setCContacts((p) => p.filter((r) => r.key !== ct.key))} aria-label="Remove contact"><Trash2 size={12} /></button>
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
