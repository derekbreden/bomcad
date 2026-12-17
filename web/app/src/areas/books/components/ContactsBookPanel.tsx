import React, { useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Edit3, Plus, Printer, Search, UserCheck, Users } from "lucide-react";
import { bomcadApi } from "../../../api/client";
import { DrawerModal } from "../../../components/DrawerModal";
import { MailingLabels } from "../../../components/MailingLabels";
import { countOf, paymentTermsLabel } from "../../../lib/format";
import { getProfileConfig } from "../../../lib/profiles";
import { useAppState } from "../../../state/AppStateContext";
import type { CustomerRecord, Form1099Type, VendorRecord } from "../../../types/domain";
import { LoadErrorBanner } from "./LoadErrorBanner";

export interface MasterContactItem {
  id: string;
  version: number;
  code: string;
  name: string;
  email: string;
  phone: string;
  paymentTermsDays?: number;
  taxExempt?: boolean;
  taxIdTin?: string;
  legalEntityType?: string;
  track1099?: boolean;
  form1099Type?: Form1099Type;
  defaultExpenseAccount?: string;
  street?: string;
  city?: string;
  state?: string;
  postalCode?: string;
  raw: Record<string, unknown>;
}

const PREVIEW_CUSTOMERS: MasterContactItem[] = [
  {
    id: "CUST-CARGILL",
    version: 1,
    code: "CARGILL",
    name: "Cargill Grain Elevator",
    email: "settlements@cargill.example",
    phone: "(402) 555-0118",
    paymentTermsDays: 15,
    taxExempt: true,
    city: "York",
    state: "NE",
    raw: {},
  },
  {
    id: "CUST-VOLT",
    version: 1,
    code: "VOLTTRACK",
    name: "VoltTrack Robotics Inc.",
    email: "ap@volttrack.example",
    phone: "(512) 555-0192",
    paymentTermsDays: 30,
    taxExempt: false,
    city: "Austin",
    state: "TX",
    raw: {},
  },
];

const PREVIEW_VENDORS: MasterContactItem[] = [
  {
    id: "V-FRONTIER",
    version: 1,
    code: "FRONTIER",
    name: "Frontier Ag Co-op",
    email: "billing@frontiercoop.example",
    phone: "(402) 555-0144",
    paymentTermsDays: 30,
    track1099: false,
    form1099Type: "none",
    defaultExpenseAccount: "5110",
    city: "Lincoln",
    state: "NE",
    raw: {},
  },
  {
    id: "V-CUSTOM-HARVEST",
    version: 1,
    code: "HARVEST",
    name: "Miller Custom Combining LLC",
    email: "miller@harvest.example",
    phone: "(402) 555-0188",
    paymentTermsDays: 15,
    taxIdTin: "47-1234567",
    legalEntityType: "llc",
    track1099: true,
    form1099Type: "nec",
    defaultExpenseAccount: "6210",
    city: "Seward",
    state: "NE",
    raw: {},
  },
];

export function useMasterContacts(kind: "customers" | "vendors", enabled = true, company?: string) {
  const { activeTenant, activeTenantObj, liveAuthenticated } = useAppState();
  const companyCode = company ?? activeTenantObj?.companies?.[0] ?? "US01";
  return useQuery({
    queryKey: company ? ["master-contacts", activeTenant, kind, company] : ["master-contacts", activeTenant, kind],
    queryFn: () => bomcadApi.listMaster(activeTenant, kind, { company: companyCode, limit: 500 }),
    enabled: liveAuthenticated && enabled,
    retry: false,
    select: extractMasterContacts,
  });
}

export function extractMasterContacts(
  raw: { items?: Array<{ id: string; version: number; archived: boolean; data: Record<string, unknown> }> } | undefined,
): MasterContactItem[] {
  if (!raw || !Array.isArray(raw.items)) return [];
  return raw.items
    .filter((row) => !row.archived)
    .map((row) => {
      const d = (row.data ?? {}) as Record<string, unknown>;
      const addr = (d.address ?? d.billing_address ?? {}) as Record<string, unknown>;
      return {
        id: String(d.id ?? row.id),
        version: row.version ?? 1,
        code: String(d.code ?? d.id ?? row.id),
        name: String(d.name ?? d.legal_name ?? d.code ?? row.id),
        email: typeof d.email === "string" ? d.email : "",
        phone: typeof d.phone === "string" ? d.phone : "",
        paymentTermsDays: typeof d.payment_terms_days === "number" ? d.payment_terms_days : undefined,
        taxExempt: Boolean(d.tax_exempt),
        taxIdTin: typeof d.tax_id_tin === "string" ? d.tax_id_tin : "",
        legalEntityType: typeof d.legal_entity_type === "string" ? d.legal_entity_type : "",
        track1099: Boolean(d.track_1099),
        form1099Type: (typeof d.form_1099_type === "string" ? d.form_1099_type : "none") as Form1099Type,
        defaultExpenseAccount:
          typeof d.default_expense_account === "string" ? d.default_expense_account : "",
        street: typeof addr.street === "string" ? addr.street : "",
        city: typeof addr.city === "string" ? addr.city : "",
        state: typeof addr.state === "string" ? addr.state : "",
        postalCode: typeof addr.postal_code === "string" ? addr.postal_code : "",
        raw: d,
      };
    })
    .sort((a, b) => a.name.localeCompare(b.name));
}


/**
 * The id a customer or vendor entered by name gets: the one Add New gives the first contact of
 * that name, from the whole name.
 */
export function contactIdForName(kind: "customers" | "vendors", name: string): string {
  const slug = name.trim().toUpperCase().replace(/[^A-Z0-9]+/g, "-").replace(/^-+|-+$/g, "").slice(0, 48);
  return `${kind === "vendors" ? "V" : "CUST"}-${slug || Date.now().toString().slice(-5)}`;
}

/** The id for a new contact, one no contact in `taken` has, so two people with the same name are two contacts. */
export function newContactId(kind: "customers" | "vendors", name: string, taken: Iterable<string>): string {
  const used = new Set(taken);
  const base = contactIdForName(kind, name);
  let id = base;
  for (let number = 2; used.has(id); number++) id = `${base}-${number}`;
  return id;
}

export interface ContactsBookPanelProps {
  kind: "customers" | "vendors";
  title?: string;
}

export function ContactsBookPanel({ kind, title }: ContactsBookPanelProps) {
  const {
    activeTenant,
    activeTenantObj,
    activeTenantProfile,
    isLiveServerConnected,
    liveAuthenticated,
    inspect,
    pushToast,
    reportApiError,
  } = useAppState();
  const queryClient = useQueryClient();
  const companyCode = activeTenantObj?.companies?.[0] ?? "US01";
  const isVendors = kind === "vendors";
  const singular = isVendors ? "Vendor" : "Customer";
  const booksDefaults = getProfileConfig(activeTenantProfile).books;
  const isFarm = booksDefaults.scheduleF;

  const [search, setSearch] = useState("");
  const [previewItems, setPreviewItems] = useState<MasterContactItem[]>(() =>
    isVendors ? PREVIEW_VENDORS : PREVIEW_CUSTOMERS,
  );
  const [drawerOpen, setDrawerOpen] = useState(false);
  const [editing, setEditing] = useState<MasterContactItem | null>(null);
  const [labels, setLabels] = useState(false);

  // Form fields
  const [code, setCode] = useState("");
  const [name, setName] = useState("");
  const [email, setEmail] = useState("");
  const [phone, setPhone] = useState("");
  const [termsDays, setTermsDays] = useState("");
  const [taxExempt, setTaxExempt] = useState(false);
  const [track1099, setTrack1099] = useState(false);
  const [form1099Type, setForm1099Type] = useState<Form1099Type>("nec");
  const [taxIdTin, setTaxIdTin] = useState("");
  const [entityType, setEntityType] = useState("sole_prop");
  const [defaultExpAcct, setDefaultExpAcct] = useState("");
  const [street, setStreet] = useState("");
  const [city, setCity] = useState("");
  const [stateCode, setStateCode] = useState("");
  const [postalCode, setPostalCode] = useState("");
  const [saving, setSaving] = useState(false);

  const listQuery = useMasterContacts(kind);

  const contacts = useMemo<MasterContactItem[]>(() => {
    if (isLiveServerConnected) {
      return listQuery.data ?? [];
    }
    return previewItems;
  }, [isLiveServerConnected, listQuery.data, previewItems]);

  const filtered = useMemo(() => {
    const q = search.trim().toLowerCase();
    if (!q) return contacts;
    return contacts.filter((c) =>
      `${c.id} ${c.code} ${c.name} ${c.email} ${c.phone} ${c.taxIdTin ?? ""} ${c.city ?? ""}`
        .toLowerCase()
        .includes(q),
    );
  }, [contacts, search]);
  const addresses = useMemo(() => filtered.map((c) => ({
    name: c.name, street: c.street, city: c.city, state: c.state, postalCode: c.postalCode,
  })), [filtered]);

  const openAdd = () => {
    setEditing(null);
    setCode("");
    setName("");
    setEmail("");
    setPhone("");
    setTermsDays("");
    setTaxExempt(booksDefaults.customerTaxExempt && !isVendors);
    setTrack1099(false);
    setForm1099Type("nec");
    setTaxIdTin("");
    setEntityType("sole_prop");
    setDefaultExpAcct("");
    setStreet("");
    setCity("");
    setStateCode("");
    setPostalCode("");
    setDrawerOpen(true);
  };

  const openEdit = (item: MasterContactItem) => {
    setEditing(item);
    setCode(item.code);
    setName(item.name);
    setEmail(item.email);
    setPhone(item.phone);
    setTermsDays(item.paymentTermsDays?.toString() ?? "");
    setTaxExempt(Boolean(item.taxExempt));
    setTrack1099(Boolean(item.track1099));
    setForm1099Type(item.form1099Type && item.form1099Type !== "none" ? item.form1099Type : "nec");
    setTaxIdTin(item.taxIdTin ?? "");
    setEntityType(item.legalEntityType || "sole_prop");
    setDefaultExpAcct(item.defaultExpenseAccount ?? "");
    setStreet(item.street ?? "");
    setCity(item.city ?? "");
    setStateCode(item.state ?? "");
    setPostalCode(item.postalCode ?? "");
    setDrawerOpen(true);
  };

  const handleSave = async (e: React.FormEvent) => {
    e.preventDefault();
    const cleanName = name.trim();
    if (!cleanName) {
      pushToast({ tone: "warn", title: `${singular} name is required` });
      return;
    }
    const resolvedId = editing?.id ?? (code.trim() || newContactId(kind, cleanName, contacts.map(contact => contact.id)));
    const resolvedCode = code.trim() || resolvedId;
    const terms = termsDays === "" ? undefined : Number(termsDays);
    const addressObj =
      street.trim() || city.trim() || stateCode.trim() || postalCode.trim()
        ? {
            street: street.trim(),
            city: city.trim(),
            state: stateCode.trim().toUpperCase(),
            postal_code: postalCode.trim(),
            country_iso2: "US",
          }
        : undefined;

    const payload: Record<string, unknown> = isVendors
      ? ({
          ...(editing?.raw ?? {}),
          id: resolvedId,
          company: companyCode,
          code: resolvedCode,
          name: cleanName,
          currency: "USD",
          ...(email.trim() ? { email: email.trim() } : {}),
          ...(phone.trim() ? { phone: phone.trim() } : {}),
          ...(addressObj ? { address: addressObj } : {}),
          payment_terms_days: terms,
          track_1099: track1099,
          form_1099_type: track1099 ? form1099Type : "none",
          ...(taxIdTin.trim() ? { tax_id_tin: taxIdTin.trim() } : {}),
          ...(entityType ? { legal_entity_type: entityType } : {}),
          ...(defaultExpAcct.trim() ? { default_expense_account: defaultExpAcct.trim() } : {}),
        } satisfies Partial<VendorRecord> & Record<string, unknown>)
      : ({
          ...(editing?.raw ?? {}),
          id: resolvedId,
          company: companyCode,
          code: resolvedCode,
          name: cleanName,
          ...(email.trim() ? { email: email.trim() } : {}),
          ...(phone.trim() ? { phone: phone.trim() } : {}),
          ...(addressObj ? { billing_address: addressObj } : {}),
          payment_terms_days: terms,
          tax_exempt: taxExempt,
        } satisfies Partial<CustomerRecord> & Record<string, unknown>);


    if (!isLiveServerConnected) {
      const nextItem: MasterContactItem = {
        id: resolvedId,
        version: (editing?.version ?? 0) + 1,
        code: resolvedCode,
        name: cleanName,
        email: email.trim(),
        phone: phone.trim(),
        paymentTermsDays: terms,
        taxExempt,
        track1099,
        form1099Type: track1099 ? form1099Type : "none",
        taxIdTin: taxIdTin.trim(),
        legalEntityType: entityType,
        defaultExpenseAccount: defaultExpAcct.trim(),
        street: street.trim(),
        city: city.trim(),
        state: stateCode.trim().toUpperCase(),
        postalCode: postalCode.trim(),
        raw: payload,
      };
      setPreviewItems((prev) =>
        editing
          ? prev.map((p) => (p.id === editing.id ? nextItem : p))
          : [nextItem, ...prev],
      );
      pushToast({
        tone: "ok",
        title: `${editing ? "Updated" : "Added"} ${singular}: ${cleanName}`,
      });
      setDrawerOpen(false);
      return;
    }

    setSaving(true);
    try {
      if (editing) {
        await bomcadApi.updateMaster(activeTenant, kind, editing.id, editing.version, payload);
      } else {
        await bomcadApi.createMaster(activeTenant, kind, payload);
      }
      // Also mirror 1099 vendor tax profile when track_1099 + TIN are provided so 1099-IRIS stays synced
      if (isVendors && track1099 && taxIdTin.trim()) {
        await bomcadApi
          .booksOp(activeTenant, "books.vendors.tax_profile.upsert", {
            vendor_id: resolvedId,
            legal_name: cleanName,
            tin_or_ein: taxIdTin.trim(),
            entity_type: entityType || "sole_prop",
            track_1099: true,
            form_1099_type: form1099Type === "misc_rent" ? "misc_rent" : "nec",
            w9_on_file: true,
            address: [street.trim(), city.trim(), stateCode.trim(), postalCode.trim()]
              .filter(Boolean)
              .join(", ") || undefined,
          })
          .catch(() => {});
      }
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["master-contacts", activeTenant, kind] }),
        queryClient.invalidateQueries({ queryKey: ["books-1099", activeTenant] }),
        ...(!isVendors ? [
          queryClient.invalidateQueries({ queryKey: ["master-customers-cpq", activeTenant] }),
          queryClient.invalidateQueries({ queryKey: ["books-service-customers", activeTenant] }),
          queryClient.invalidateQueries({ queryKey: ["sales-customer-360", activeTenant] }),
        ] : []),
      ]);
      pushToast({
        tone: "ok",
        title: `${editing ? "Updated" : "Added"} ${singular}: ${cleanName}`,
        detail: isVendors && track1099 ? "1099 tracking enabled for this payee." : undefined,
      });
      setDrawerOpen(false);
    } catch (err) {
      reportApiError(`${editing ? "Update" : "Add"} ${singular.toLowerCase()}`, err);
    } finally {
      setSaving(false);
    }
  };

  return (
    <div className="card" data-testid={`books-contacts-panel-${kind}`}>
      <div className="card-header" style={{ flexWrap: "wrap", gap: 8 }}>
        <h2 className="card-title">
          {isVendors ? <UserCheck size={14} /> : <Users size={14} />}
          <span>{title ?? (isVendors ? "Vendors & Payees" : "Customers")} ({filtered.length})</span>
        </h2>
        <div style={{ display: "flex", gap: 8, alignItems: "center", flexWrap: "wrap" }}>
          <div style={{ position: "relative", minWidth: 200 }}>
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
              type="search"
              className="input"
              style={{ paddingLeft: 28, width: "100%" }}
              placeholder={`Search ${isVendors ? "vendors & payees" : "customers"}…`}
              value={search}
              onChange={(e) => setSearch(e.target.value)}
              data-testid={`contacts-search-${kind}`}
            />
          </div>
          {filtered.length > 0 && (
            <button type="button" className="btn" onClick={() => setLabels(true)} data-testid={`contacts-labels-btn-${kind}`}>
              <Printer size={13} />
              <span>Print labels</span>
            </button>
          )}
          <button
            type="button"
            className="btn btn-primary"
            onClick={openAdd}
            data-testid={`contacts-add-btn-${kind}`}
          >
            <Plus size={13} />
            <span>Add {singular}</span>
          </button>
        </div>
      </div>

      {liveAuthenticated && listQuery.error && (
        <div className="card-body">
          <LoadErrorBanner
            what={isVendors ? "vendors" : "customers"}
            error={listQuery.error}
            onRetry={() => void listQuery.refetch()}
          />
        </div>
      )}

      <div className="table-wrap">
        <table className="data-table">
          <thead>
            <tr>
              <th>Name</th>
              <th>Email / Phone</th>
              <th>Terms</th>
              {isVendors ? <th>1099 / TIN</th> : <th>Tax Status</th>}
              <th className="align-right">Actions</th>
            </tr>
          </thead>
          <tbody>
            {liveAuthenticated && listQuery.isLoading && filtered.length === 0 ? (
              <tr>
                <td colSpan={5} style={{ textAlign: "center", color: "var(--text-muted)", padding: 18 }}>
                  Loading {isVendors ? "vendors & payees" : "customers"}…
                </td>
              </tr>
            ) : filtered.length === 0 ? (
              <tr>
                <td colSpan={5} style={{ textAlign: "center", color: "var(--text-muted)", padding: 18 }}>
                  No {isVendors ? "vendors" : "customers"} yet — click{" "}
                  <strong>Add {singular}</strong> to save your first contact.
                </td>
              </tr>
            ) : (
              filtered.map((c) => (
                <tr
                  key={c.id}
                  style={{ cursor: "pointer" }}
                  onClick={() =>
                    inspect({
                      id: c.id,
                      kind: singular,
                      area: "books",
                      title: c.name,
                      subtitle: c.code !== c.name ? c.code : undefined,
                      status: {
                        label: isVendors
                          ? c.track1099
                            ? c.form1099Type === "misc_rent"
                              ? "1099-MISC"
                              : "1099-NEC"
                            : "Standard"
                          : c.taxExempt
                            ? "Tax Exempt"
                            : "Active",
                        tone: isVendors && c.track1099 ? "amber" : "green",
                      },
                      deepLink: `bomcad://${activeTenant}/books/${kind}/${c.id}`,
                      sections: [
                        {
                          title: "Contact Details",
                          items: [
                            { label: "ID", value: c.id, mono: true },
                            { label: "Email", value: c.email || "—" },
                            { label: "Phone", value: c.phone || "—" },
                            {
                              label: "Location",
                              value: [c.city, c.state].filter(Boolean).join(", ") || "—",
                            },
                            ...(isVendors
                              ? [
                                  { label: "1099 Tracked", value: c.track1099 ? "Yes" : "No" },
                                  { label: "TIN / EIN", value: c.taxIdTin || "Missing", mono: true },
                                  {
                                    label: "Default Expense Account",
                                    value: c.defaultExpenseAccount || "—",
                                    mono: true,
                                  },
                                ]
                              : [{ label: "Tax Exempt", value: c.taxExempt ? "Yes" : "No" }]),
                          ],
                        },
                      ],
                    })
                  }
                >
                  <td>
                    <div style={{ fontWeight: 550 }}>{c.name}</div>
                    {(c.city || c.state) && (
                      <div style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                        {[c.city, c.state].filter(Boolean).join(", ")}
                      </div>
                    )}
                  </td>
                  <td>
                    <div style={{ fontSize: "var(--text-xs)" }}>{c.email || "—"}</div>
                    {c.phone && (
                      <div className="mono" style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                        {c.phone}
                      </div>
                    )}
                  </td>
                  <td className="num">{c.paymentTermsDays == null ? "—" : paymentTermsLabel(c.paymentTermsDays)}</td>
                  <td>
                    {isVendors ? (
                      c.track1099 ? (
                        <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                          <span>{c.form1099Type === "misc_rent" ? "1099-MISC" : "1099-NEC"}</span>
                          <span className="mono" style={{ fontSize: "var(--text-xs)" }}>
                            {c.taxIdTin || "TIN needed"}
                          </span>
                        </div>
                      ) : (
                        <span style={{ color: "var(--text-muted)", fontSize: "var(--text-xs)" }}>—</span>
                      )
                    ) : (
                      <span>{c.taxExempt ? "Tax exempt" : "Taxable"}</span>
                    )}
                  </td>
                  <td className="align-right" onClick={(e) => e.stopPropagation()}>
                    <button
                      type="button"
                      className="btn btn-ghost"
                      onClick={() => openEdit(c)}
                      data-testid={`contacts-edit-${kind}-${c.id}`}
                    >
                      <Edit3 size={12} />
                      <span>Edit</span>
                    </button>
                  </td>
                </tr>
              ))
            )}
          </tbody>
        </table>
      </div>

      <DrawerModal
        open={drawerOpen}
        onClose={() => setDrawerOpen(false)}
        title={editing ? `Edit ${singular}: ${editing.name}` : `Add New ${singular}`}
        subtitle={
          isVendors
            ? "Saved directly to your vendor list and available in bills, checks, and 1099s."
            : "Saved directly to your customer list and available in invoices, estimates, and deposits."
        }
        width="md"
        testId={`contacts-drawer-${kind}`}
        footer={
          <>
            <button type="button" className="btn" onClick={() => setDrawerOpen(false)} disabled={saving}>
              Cancel
            </button>
            <button
              type="submit"
              form={`contacts-form-${kind}`}
              className="btn btn-primary"
              disabled={saving}
              data-testid={`contacts-save-btn-${kind}`}
            >
              {saving ? "Saving…" : editing ? `Save ${singular}` : `Add ${singular}`}
            </button>
          </>
        }
      >
        <form
          id={`contacts-form-${kind}`}
          onSubmit={(e) => void handleSave(e)}
          style={{ display: "flex", flexDirection: "column", gap: 10 }}
        >
          <div className="form-grid">
            <div className="field">
              <label htmlFor={`ct-name-${kind}`}>{singular} Name</label>
              <input
                id={`ct-name-${kind}`}
                className="input"
                placeholder={
                  isVendors
                    ? isFarm
                      ? "e.g. Frontier Ag Co-op"
                      : "e.g. Midwest Steel Supply"
                    : isFarm
                      ? "e.g. Cargill Grain Elevator"
                      : "e.g. Horizon Builders"
                }
                value={name}
                onChange={(e) => setName(e.target.value)}
                required
              />
            </div>
            <div className="field">
              <label htmlFor={`ct-code-${kind}`}>Short Code (Optional)</label>
              <input
                id={`ct-code-${kind}`}
                className="input mono"
                placeholder="Auto-generated if blank"
                value={code}
                onChange={(e) => setCode(e.target.value)}
                disabled={Boolean(editing)}
              />
            </div>
            <div className="field">
              <label htmlFor={`ct-email-${kind}`}>Email</label>
              <input
                id={`ct-email-${kind}`}
                type="email"
                className="input"
                value={email}
                onChange={(e) => setEmail(e.target.value)}
              />
            </div>
            <div className="field">
              <label htmlFor={`ct-phone-${kind}`}>Phone</label>
              <input
                id={`ct-phone-${kind}`}
                className="input"
                value={phone}
                onChange={(e) => setPhone(e.target.value)}
              />
            </div>
          </div>

          <div className="form-grid">
            <div className="field">
              <label htmlFor={`ct-street-${kind}`}>Street Address</label>
              <input
                id={`ct-street-${kind}`}
                className="input"
                value={street}
                onChange={(e) => setStreet(e.target.value)}
              />
            </div>
            <div className="field">
              <label htmlFor={`ct-city-${kind}`}>City</label>
              <input
                id={`ct-city-${kind}`}
                className="input"
                value={city}
                onChange={(e) => setCity(e.target.value)}
              />
            </div>
            <div className="field">
              <label htmlFor={`ct-state-${kind}`}>State</label>
              <input
                id={`ct-state-${kind}`}
                className="input mono"
                maxLength={2}
                value={stateCode}
                onChange={(e) => setStateCode(e.target.value.toUpperCase())}
              />
            </div>
            <div className="field">
              <label htmlFor={`ct-zip-${kind}`}>ZIP</label>
              <input
                id={`ct-zip-${kind}`}
                className="input mono"
                value={postalCode}
                onChange={(e) => setPostalCode(e.target.value)}
              />
            </div>
          </div>

          <div className="form-grid">
            <div className="field">
              <label htmlFor={`ct-terms-${kind}`}>Payment terms (days)</label>
              <input
                id={`ct-terms-${kind}`}
                type="number"
                min={0}
                className="input num"
                placeholder="None"
                value={termsDays}
                onChange={(e) => setTermsDays(e.target.value)}
              />
            </div>
            {isVendors && (
              <div className="field">
                <label htmlFor={`ct-exp-${kind}`}>Default Expense Account</label>
                <input
                  id={`ct-exp-${kind}`}
                  className="input mono"
                  placeholder="e.g. 5110 or 6320"
                  value={defaultExpAcct}
                  onChange={(e) => setDefaultExpAcct(e.target.value)}
                />
              </div>
            )}
          </div>

          {!isVendors ? (
            <label style={{ display: "inline-flex", alignItems: "center", gap: 6, fontSize: "var(--text-sm)" }}>
              <input
                type="checkbox"
                checked={taxExempt}
                onChange={(e) => setTaxExempt(e.target.checked)}
              />
              <span>Tax-exempt customer (resale / agricultural exemption)</span>
            </label>
          ) : (
            <div
              style={{
                padding: 10,
                borderRadius: "var(--radius-sm)",
                border: "1px solid var(--border-hairline)",
                display: "flex",
                flexDirection: "column",
                gap: 8,
              }}
            >
              <label style={{ display: "inline-flex", alignItems: "center", gap: 6, fontSize: "var(--text-sm)", fontWeight: 550 }}>
                <input
                  type="checkbox"
                  checked={track1099}
                  onChange={(e) => setTrack1099(e.target.checked)}
                />
                <span>Track payments for IRS 1099 (Contractors / Cash Landlords)</span>
              </label>
              {track1099 && (
                <div className="form-grid">
                  <div className="field">
                    <label htmlFor="ct-v-tin">Tax ID (TIN / EIN / SSN)</label>
                    <input
                      id="ct-v-tin"
                      className="input mono"
                      placeholder="XX-XXXXXXX"
                      value={taxIdTin}
                      onChange={(e) => setTaxIdTin(e.target.value)}
                    />
                  </div>
                  <div className="field">
                    <label htmlFor="ct-v-1099-type">1099 Form</label>
                    <select
                      id="ct-v-1099-type"
                      className="select"
                      value={form1099Type}
                      onChange={(e) =>
                        setForm1099Type(e.target.value === "misc_rent" ? "misc_rent" : "nec")
                      }
                    >
                      <option value="nec">1099-NEC (Services / Custom Hire)</option>
                      <option value="misc_rent">1099-MISC Box 1 (Cash Rent)</option>
                    </select>
                  </div>
                  <div className="field">
                    <label htmlFor="ct-v-entity">Entity Type</label>
                    <select
                      id="ct-v-entity"
                      className="select"
                      value={entityType}
                      onChange={(e) => setEntityType(e.target.value)}
                    >
                      <option value="individual">Individual</option>
                      <option value="sole_prop">Sole Proprietorship</option>
                      <option value="partnership">Partnership</option>
                      <option value="llc">LLC</option>
                      <option value="s_corp">S-Corporation</option>
                      <option value="c_corp">C-Corporation</option>
                    </select>
                  </div>
                </div>
              )}
            </div>
          )}
        </form>
      </DrawerModal>
      {labels && <MailingLabels addresses={addresses} onClose={() => setLabels(false)} />}
    </div>
  );
}

/**
 * Reusable searchable Customer or Vendor picker with an inline `+ Add New` toggle.
 * Preserves free-text typing while offering instant search and master-record selection.
 */
export interface ContactPickerFieldProps {
  kind: "customers" | "vendors";
  label?: string;
  company?: string;
  selectedId?: string;
  selectedName?: string;
  emptyOption?: string;
  allowCreate?: boolean;
  onClear?: () => void;
  onSelect: (contact: {
    id: string;
    name: string;
    taxIdTin?: string;
    defaultExpenseAccount?: string;
    track1099?: boolean;
    form1099Type?: Form1099Type;
  }) => void;
  testId?: string;
}

export function ContactPickerField({
  kind,
  label,
  company,
  selectedId,
  selectedName,
  emptyOption,
  allowCreate = true,
  onClear,
  onSelect,
  testId,
}: ContactPickerFieldProps) {
  const {
    activeTenant,
    activeTenantObj,
    isLiveServerConnected,
    pushToast,
    reportApiError,
  } = useAppState();
  const queryClient = useQueryClient();
  const companyCode = company ?? activeTenantObj?.companies?.[0] ?? "US01";
  const isVendors = kind === "vendors";
  const singular = isVendors ? "Vendor" : "Customer";

  const [adding, setAdding] = useState(false);
  const [quickName, setQuickName] = useState("");
  const [quickEmail, setQuickEmail] = useState("");
  const [quickTin, setQuickTin] = useState("");
  const [quick1099, setQuick1099] = useState(false);
  const [creating, setCreating] = useState(false);

  const listQuery = useMasterContacts(kind, true, company);

  const contacts = useMemo<MasterContactItem[]>(() => {
    if (isLiveServerConnected) return listQuery.data ?? [];
    return isVendors ? PREVIEW_VENDORS : PREVIEW_CUSTOMERS;
  }, [isLiveServerConnected, listQuery.data, isVendors]);

  const handleQuickCreate = async () => {
    const cleanName = quickName.trim();
    if (!cleanName) {
      pushToast({ tone: "warn", title: `Enter a ${singular.toLowerCase()} name` });
      return;
    }
    const id = newContactId(kind, cleanName, contacts.map(contact => contact.id));
    const payload: Record<string, unknown> = isVendors
      ? {
          id,
          company: companyCode,
          code: id,
          name: cleanName,
          currency: "USD",
          ...(quickEmail.trim() ? { email: quickEmail.trim() } : {}),
          track_1099: quick1099,
          form_1099_type: quick1099 ? "nec" : "none",
          ...(quickTin.trim() ? { tax_id_tin: quickTin.trim() } : {}),
        }
      : {
          id,
          company: companyCode,
          code: id,
          name: cleanName,
          ...(quickEmail.trim() ? { email: quickEmail.trim() } : {}),
        };

    if (!isLiveServerConnected) {
      onSelect({
        id,
        name: cleanName,
        taxIdTin: quickTin.trim() || undefined,
        track1099: quick1099,
        form1099Type: quick1099 ? "nec" : "none",
      });
      setAdding(false);
      setQuickName("");
      setQuickEmail("");
      setQuickTin("");
      setQuick1099(false);
      pushToast({ tone: "ok", title: `Added ${singular}: ${cleanName}` });
      return;
    }

    setCreating(true);
    try {
      await bomcadApi.createMaster(activeTenant, kind, payload);
      await queryClient.invalidateQueries({ queryKey: ["master-contacts", activeTenant, kind] });
      onSelect({
        id,
        name: cleanName,
        taxIdTin: quickTin.trim() || undefined,
        track1099: quick1099,
        form1099Type: quick1099 ? "nec" : "none",
      });
      setAdding(false);
      setQuickName("");
      setQuickEmail("");
      setQuickTin("");
      setQuick1099(false);
      pushToast({ tone: "ok", title: `Saved ${singular}: ${cleanName}` });
    } catch (err) {
      reportApiError(`Add ${singular.toLowerCase()}`, err);
    } finally {
      setCreating(false);
    }
  };

  return (
    <div style={{ display: "flex", flexDirection: "column", gap: 6 }} data-testid={testId}>
      <div style={{ display: "flex", alignItems: "flex-end", gap: 6 }}>
        <div className="field" style={{ flex: 1, margin: 0 }}>
          <label htmlFor={`picker-${kind}-${testId ?? "default"}`}>
            {label ?? `Choose Saved ${singular}`}
          </label>
          <select
            id={`picker-${kind}-${testId ?? "default"}`}
            className="select"
            value={
              contacts.some((c) => c.id === selectedId)
                ? selectedId
                : contacts.find(
                    (c) =>
                      selectedName &&
                      c.name.toLowerCase() === selectedName.trim().toLowerCase(),
                  )?.id ?? ""
            }
            onChange={(e) => {
              const found = contacts.find((c) => c.id === e.target.value);
              if (found) {
                onSelect({
                  id: found.id,
                  name: found.name,
                  taxIdTin: found.taxIdTin,
                  defaultExpenseAccount: found.defaultExpenseAccount,
                  track1099: found.track1099,
                  form1099Type: found.form1099Type,
                });
              } else if (!e.target.value) {
                onClear?.();
              }
            }}
          >
            <option value="">
              {emptyOption ?? (contacts.length > 0
                ? `— Pick from ${countOf(contacts.length, `saved ${singular.toLowerCase()}`)} —`
                : `— No saved ${kind} yet —`)}
            </option>
            {contacts.map((c) => (
              <option key={c.id} value={c.id}>
                {c.name}
                {c.city ? ` · ${c.city}` : ""}
                {isVendors && c.track1099 ? " · 1099" : ""}
              </option>
            ))}
          </select>
        </div>
        {allowCreate && <button
          type="button"
          className="btn"
          onClick={() => setAdding((v) => !v)}
          data-testid={`picker-add-toggle-${kind}`}
        >
          <Plus size={12} />
          <span>{adding ? "Close" : "Add New"}</span>
        </button>}
      </div>

      {allowCreate && adding && (
        <div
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
          <div className="form-grid">
            <div className="field">
              <label>New {singular} Name</label>
              <input
                className="input"
                placeholder={`Enter ${singular.toLowerCase()} name`}
                value={quickName}
                onChange={(e) => setQuickName(e.target.value)}
              />
            </div>
            <div className="field">
              <label>Email (Optional)</label>
              <input
                className="input"
                type="email"
                placeholder="name@example.com"
                value={quickEmail}
                onChange={(e) => setQuickEmail(e.target.value)}
              />
            </div>
            {isVendors && (
              <div className="field">
                <label>TIN / EIN (Optional)</label>
                <input
                  className="input mono"
                  placeholder="XX-XXXXXXX"
                  value={quickTin}
                  onChange={(e) => setQuickTin(e.target.value)}
                />
              </div>
            )}
          </div>
          <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 8 }}>
            {isVendors ? (
              <label style={{ display: "inline-flex", alignItems: "center", gap: 6, fontSize: "var(--text-xs)" }}>
                <input
                  type="checkbox"
                  checked={quick1099}
                  onChange={(e) => setQuick1099(e.target.checked)}
                />
                <span>1099-eligible payee</span>
              </label>
            ) : (
              <span />
            )}
            <button
              type="button"
              className="btn btn-primary"
              disabled={creating}
              onClick={() => void handleQuickCreate()}
              data-testid={`picker-quick-save-${kind}`}
            >
              {creating ? "Saving…" : `Save & Select ${singular}`}
            </button>
          </div>
        </div>
      )}
    </div>
  );
}
