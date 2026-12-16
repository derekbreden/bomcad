import React, { useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  CalendarClock,
  Camera,
  Dog,
  KeyRound,
  MapPin,
  Plus,
  TrendingUp,
  Users,
} from "lucide-react";
import { DrawerModal } from "../../../components/DrawerModal";
import { bomcadApi } from "../../../api/client";
import {
  countOf,
  fileToBase64,
  formatMoney,
  parseDecimal,
  todayIsoDate,
  yearStartIsoDate,
} from "../../../lib/format";
import { LOCAL_JURISDICTION_PRESETS, US_STATES_TAX_TABLE } from "../../../lib/states";
import { visitTerms } from "../../issues/visitDates";
import { emitNavHints } from "../../../lib/navHints";
import { ScheduleVisit } from "../../issues/ScheduleVisit";
import { VisitProof } from "../../issues/VisitProof";
import { RecordLink } from "../../../components/RecordLink";
import { jobStatus, readyToInvoice, useWork, visitWhen, type Visit } from "../../issues/work";
import { useAppState } from "../../../state/AppStateContext";
import "../../issues/work.css";

export interface LiveServiceCustomer {
  customer_id: string;
  name: string;
  active?: boolean;
  payment_terms_days?: number;
  billing_address?: { street: string; street2?: string; city: string; state: string; postal_code: string };
  email?: string;
  phone?: string;
  default_tax_zone?: string;
  default_revenue_account?: string;
  properties: Array<{
    property_id: string;
    label: string;
    street?: string;
    city?: string;
    state?: string;
    postal_code?: string;
    lot_sqft?: string;
    gate_code?: string;
    dog_warning?: boolean;
    mowing_height_in?: string;
    tax_zone?: string;
    notes?: string;
  }>;
}

export interface LiveServiceRouteRaw {
  route_id: string;
  name: string;
  customer_id: string;
  property_id: string;
  active?: boolean;
  cadence: string;
  day_of_week: number;
  start_date: string;
  next_due_date: string;
  price: string;
  taxable: boolean;
  assigned_crew_id?: string;
}

export interface ServiceCrmPanelProps {
  customers: LiveServiceCustomer[];
  onVisit?: (id: string) => void;
}

interface Booking {
  customerId?: string;
  propertyId?: string;
}

export function ServiceCrmPanel({ customers, onVisit }: ServiceCrmPanelProps) {
  const work = useWork();
  const { activeTenant, liveAuthenticated, navigate, pushToast, reportApiError } = useAppState();
  const canManage = liveAuthenticated && work.canSchedule;
  const canLog = liveAuthenticated && work.canFinish;
  const visits = work.jobs.data ?? [];
  const history = visits.filter(job => job.visit.status !== "scheduled");
  const today = todayIsoDate();
  const scheduled = useMemo(() => {
    const sites = new Map<string, Visit[]>();
    for (const { visit } of work.jobs.data ?? []) {
      if (visit.status !== "scheduled") continue;
      const key = JSON.stringify([visit.customer_id, visit.property_id]);
      const stops = sites.get(key);
      if (stops) stops.push(visit);
      else sites.set(key, [visit]);
    }
    for (const stops of sites.values()) {
      stops.sort((a, b) => a.visit_date.localeCompare(b.visit_date) ||
        (a.appointment?.start_time ?? "").localeCompare(b.appointment?.start_time ?? ""));
    }
    return sites;
  }, [work.jobs.data]);
  const [booking, setBooking] = useState<Booking>();
  const [newSite, setNewSite] = useState<Booking>();
  const calendar = (visit?: Visit) => {
    emitNavHints({
      "bomcad.work.calendarDate": visit?.visit_date ?? todayIsoDate(),
      "bomcad.work.calendarCrew": visit?.crew_id ?? "",
    });
    navigate("work.jobs");
  };
  const queryClient = useQueryClient();

  // Drawers
  const [customerDrawerOpen, setCustomerDrawerOpen] = useState(false);
  const [submitting, setSubmitting] = useState(false);
  const [attachingVisitId, setAttachingVisitId] = useState<string | null>(null);

  // Customer + Property form state
  const [custId, setCustId] = useState(() => `CUST-${Date.now().toString(36).toUpperCase()}`);
  const [custName, setCustName] = useState("");
  const [custEmail, setCustEmail] = useState("");
  const [custPhone, setCustPhone] = useState("");
  const [custTaxZone, setCustTaxZone] = useState("");
  const [propLabel, setPropLabel] = useState("");
  const [propStreet, setPropStreet] = useState("");
  const [propCity, setPropCity] = useState("");
  const [propState, setPropState] = useState("");
  const [propZip, setPropZip] = useState("");
  const [propSqft, setPropSqft] = useState("");
  const [propGateCode, setPropGateCode] = useState("");
  const [propDogWarning, setPropDogWarning] = useState(false);
  const [propMowHeight, setPropMowHeight] = useState("");
  const [propNotes, setPropNotes] = useState("");
  const [billToProperty, setBillToProperty] = useState(true);
  const [billStreet, setBillStreet] = useState("");
  const [billCity, setBillCity] = useState("");
  const [billState, setBillState] = useState("");
  const [billZip, setBillZip] = useState("");

  // Profitability date window
  const [profFrom, setProfFrom] = useState(yearStartIsoDate);
  const [profTo, setProfTo] = useState(todayIsoDate);

  const profitabilityQuery = useQuery({
    queryKey: ["books-service-profitability", activeTenant, profFrom, profTo],
    queryFn: () =>
      bomcadApi.booksOp<Record<string, unknown>>(activeTenant, "books.service.profitability", {
        from: profFrom,
        to: profTo,
      }),
    enabled: liveAuthenticated,
    retry: false,
  });

  const profRows = useMemo(() => {
    const raw = profitabilityQuery.data;
    if (!raw || !Array.isArray(raw.rows)) return [];
    return raw.rows as Array<Record<string, unknown>>;
  }, [profitabilityQuery.data]);

  const invalidateCrm = async () => {
    await Promise.all([
      queryClient.invalidateQueries({ queryKey: ["books-service-customers", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["service-jobs", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["books-routes", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["books-visits", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["books-service-profitability", activeTenant] }),
    ]);
  };

  const openNewCustomer = () => {
    setCustId(`CUST-${Date.now().toString(36).toUpperCase()}`);
    setCustName("");
    setCustTaxZone("");
    setCustEmail("");
    setCustPhone("");
    setPropLabel("");
    setPropStreet("");
    setPropCity("");
    setPropState("");
    setPropZip("");
    setPropSqft("");
    setPropGateCode("");
    setPropDogWarning(false);
    setPropMowHeight("");
    setPropNotes("");
    setBillToProperty(true);
    setBillStreet("");
    setBillCity("");
    setBillState("");
    setBillZip("");
    setCustomerDrawerOpen(true);
  };

  const handleUpsertCustomer = async (e: React.FormEvent) => {
    e.preventDefault();
    const billing = billToProperty
      ? { street: propStreet, city: propCity, state: propState, postal_code: propZip }
      : { street: billStreet, city: billCity, state: billState, postal_code: billZip };
    const billingAddress =
      billing.street.trim() || billing.city.trim() || billing.postal_code.trim()
        ? {
            street: billing.street.trim(),
            city: billing.city.trim(),
            state: billing.state.trim().toUpperCase(),
            postal_code: billing.postal_code.trim(),
            country_iso2: "US",
          }
        : undefined;
    const payload = {
      customer_id: custId.trim() || `CUST-${Date.now().toString(36).toUpperCase()}`,
      name: custName.trim() || "Service Customer",
      email: custEmail.trim() || undefined,
      phone: custPhone.trim() || undefined,
      default_tax_zone: custTaxZone.trim() || undefined,
      ...(billingAddress ? { billing_address: billingAddress } : {}),
      properties: [
        {
          property_id: "PROP-01",
          label: propLabel.trim() || "Property",
          street: propStreet.trim(),
          city: propCity.trim(),
          state: propState.trim(),
          postal_code: propZip.trim(),
          lot_sqft: propSqft.trim() ? parseDecimal(propSqft).toFixed(0) : undefined,
          gate_code: propGateCode.trim() || undefined,
          dog_warning: propDogWarning,
          mowing_height_in: propMowHeight.trim() ? parseDecimal(propMowHeight).toFixed(2) : undefined,
          tax_zone: custTaxZone.trim() || undefined,
          notes: propNotes.trim() || undefined,
        },
      ],
      active: true,
    };

    if (!canManage) return;
    setSubmitting(true);
    try {
      await bomcadApi.booksOp(activeTenant, "books.service.customers.upsert", payload);
      await invalidateCrm();
      setNewSite({ customerId: payload.customer_id, propertyId: payload.properties[0].property_id });
      pushToast({ tone: "ok", title: `Saved ${payload.name}` });
      setCustomerDrawerOpen(false);
    } catch (err) {
      reportApiError("Save service customer", err);
    } finally {
      setSubmitting(false);
    }
  };

  const handleAttachVisitProofPhoto = async (visitId: string, file: File | null) => {
    if (!file || !canLog) return;
    setAttachingVisitId(visitId);
    try {
      const contentBase64 = await fileToBase64(file);
      await bomcadApi.booksOp(activeTenant, "books.service.visits.attach_photo", {
        visit_id: visitId,
        filename: file.name,
        mime_type: file.type || "image/jpeg",
        content_base64: contentBase64,
      });
      await queryClient.invalidateQueries({ queryKey: ["service-jobs", activeTenant] });
      pushToast({
        tone: "ok",
        title: `Attached proof photo to visit ${visitId}`,
        detail: `${file.name} (${(file.size / 1024).toFixed(1)} KB) saved to visit record.`,
      });
    } catch (err) {
      reportApiError(`Attach photo to ${visitId}`, err);
    } finally {
      setAttachingVisitId(null);
    }
  };

  return (
    <div style={{ display: "flex", flexDirection: "column", gap: 14 }}>
      <div className="card">
        <div className="card-header work-row">
          <h2 className="card-title">
            <Users size={14} />
            <span>Service locations · {countOf(customers.length, "customer")}</span>
          </h2>
          <div className="visit-controls">
            {liveAuthenticated && !!visits.length && (
              <button type="button" className="btn" onClick={() => calendar()}>
                <CalendarClock size={14} />Crew calendar
              </button>
            )}
            {canManage && <>
              <button type="button" className="btn" onClick={openNewCustomer} data-testid="add-service-customer-btn">
                <Plus size={14} />Add customer
              </button>
              <button type="button" className="btn btn-primary" onClick={() => setBooking(newSite ?? {})}
                data-testid="add-recurring-route-btn">
                <Plus size={14} />Schedule visits
              </button>
            </>}
          </div>
        </div>
        {work.jobs.isError && <p role="alert">Couldn’t load visits. <button type="button" className="btn-link" onClick={() => void work.jobs.refetch()}>Try again</button></p>}
        <div className="table-wrap">
          <table className="data-table stack-on-phone">
            <thead>
              <tr>
                <th>Customer</th>
                <th>Property & Address</th>
                <th>Tax Zone</th>
                <th>Access and notes</th>
                {liveAuthenticated && <th>Booked visits</th>}
              </tr>
            </thead>
            <tbody>
              {customers.length === 0 ? (
                <tr>
                  <td colSpan={liveAuthenticated ? 5 : 4} style={{ textAlign: "center", color: "var(--text-muted)", padding: 14 }}>
                    No service locations yet.
                  </td>
                </tr>
              ) : (
                customers.flatMap((c) => {
                  const propsList =
                    c.properties.length > 0
                      ? c.properties
                      : [{ property_id: "", label: "—" }];
                  return propsList.map((p) => {
                    const key = JSON.stringify([c.customer_id, p.property_id]);
                    const booked = scheduled.get(key) ?? [];
                    const next = booked.find(v => v.visit_date >= today) ?? booked.at(-1);
                    return <tr key={key}>
                      <td>
                        <div style={{ fontWeight: 600 }}>{c.name}</div>
                        <div className="mono" style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                          {c.payment_terms_days == null ? c.email : visitTerms(c.payment_terms_days)}
                        </div>
                      </td>
                      <td data-label="Property & Address">
                        <div style={{ display: "flex", alignItems: "center", gap: 4 }}>
                          <MapPin size={12} />
                          <span>{p.label}</span>
                        </div>
                        <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                          {[p.street, p.city, p.state, p.postal_code].filter(Boolean).join(", ") || "—"}
                        </div>
                      </td>
                      <td data-label="Tax Zone" className="mono">{p.tax_zone || c.default_tax_zone || "—"}</td>
                      <td data-label="Access and notes">
                        <div style={{ display: "flex", gap: 6, flexWrap: "wrap", alignItems: "center" }}>
                          {p.gate_code && (
                            <span>
                              <KeyRound size={10} /> Gate {p.gate_code}
                            </span>
                          )}
                          {p.dog_warning && (
                            <span className="status-signal warn">
                              <Dog size={10} /> Dog on the property
                            </span>
                          )}
                          {p.mowing_height_in && <span>Cut at {p.mowing_height_in}&quot;</span>}
                          {p.lot_sqft && (
                            <span className="mono" style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                              {Number(p.lot_sqft).toLocaleString()} sq ft
                            </span>
                          )}
                        </div>
                      </td>
                      {liveAuthenticated && <td data-label="Booked visits">
                        {next && <div>
                          <button type="button" className="btn-link" onClick={() => calendar(next)}>
                            {[visitWhen(next), next.crew_id].filter(Boolean).join(" · ")}
                          </button>
                          <div className="cell-muted">{countOf(booked.length, "visit")}</div>
                        </div>}
                        {canManage && c.active !== false && <button type="button" className="btn-link"
                          onClick={() => setBooking({ customerId: c.customer_id, propertyId: p.property_id || undefined })}>
                          Schedule
                        </button>}
                      </td>}
                    </tr>;
                  });
                })
              )}
            </tbody>
          </table>
        </div>
      </div>

      <section className="card">
        <div className="card-header"><h2 className="card-title">Visit history · {history.length}</h2></div>
        <div className="table-wrap">
          <table className="data-table stack-on-phone">
            <thead><tr><th>Visit</th><th>Customer and service</th><th>Crew</th><th>Status</th><th>Invoice</th><th>Photo</th></tr></thead>
            <tbody>
              {!history.length && <tr><td colSpan={6}>No completed or skipped visits yet.</td></tr>}
              {history.map(job => {
                const v = job.visit;
                return <tr key={v.visit_id}>
                  <td data-label="Visit">{visitWhen(v)}</td>
                  <td data-label="Customer and service">
                    <strong>{job.customer}</strong>
                    <div>{[job.name, job.location].filter(Boolean).join(" · ")}</div>
                    {v.notes && <div className="cell-muted" style={{ whiteSpace: "pre-wrap", overflowWrap: "anywhere" }}>{v.notes}</div>}
                  </td>
                  <td data-label="Crew">{v.crew_id || "—"}
                    {canLog && onVisit && v.status === "completed" && <div>
                      <button type="button" className="btn-link" onClick={() => onVisit(v.visit_id)}>Crew notes</button>
                    </div>}
                  </td>
                  <td data-label="Status">{jobStatus(job)}</td>
                  <td data-label="Invoice">{v.appointment?.sales_line ?
                    <RecordLink kind="sales_order" id={v.appointment.sales_line.order_id} />
                    : v.billed_invoice_id || readyToInvoice(job) ?
                    <button type="button" className="btn-link" onClick={() => work.reviewInvoice(v)}>{v.billed_invoice_id ?? "Review draft"}</button> : "—"}</td>
                  <td data-label="Photo"><VisitProof job={job} />
                    {canLog && <label className="btn btn-ghost">
                      <Camera size={12} />
                      {attachingVisitId === v.visit_id ? "Uploading…" : "Add photo"}
                      <input type="file" accept="image/*" hidden onChange={event => {
                        const file = event.target.files?.[0] ?? null;
                        event.currentTarget.value = "";
                        void handleAttachVisitProofPhoto(v.visit_id, file);
                      }} />
                    </label>}
                  </td>
                </tr>;
              })}
            </tbody>
          </table>
        </div>
      </section>

      {/* Job & Neighborhood Profitability */}
      <div className="card" data-testid="service-profitability-card">
        <div className="card-header">
          <h2 className="card-title">
            <TrendingUp size={14} />
            <span>Profit by location</span>
          </h2>
          <div style={{ display: "flex", gap: 6, alignItems: "center", flexWrap: "wrap" }}>
            <input
              type="date"
              aria-label="Profitability from date"
              className="input mono" style={{ width: "auto" }}
              value={profFrom}
              onChange={(e) => setProfFrom(e.target.value)}
            />
            <span style={{ color: "var(--text-muted)" }}>to</span>
            <input
              type="date"
              aria-label="Profitability to date"
              className="input mono" style={{ width: "auto" }}
              value={profTo}
              onChange={(e) => setProfTo(e.target.value)}
            />
          </div>
        </div>
        <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 10 }}>
          {profitabilityQuery.data && (
            <div className="banner banner-info" style={{ justifyContent: "space-between", flexWrap: "wrap" }}>
              <span>
                Revenue <strong>{formatMoney(String(profitabilityQuery.data.total_revenue ?? "0"))}</strong> ·
                Crew <strong>{formatMoney(String(profitabilityQuery.data.total_crew_cost ?? "0"))}</strong> ·
                Mileage <strong>{formatMoney(String(profitabilityQuery.data.total_mileage_cost ?? "0"))}</strong> ·
                Direct <strong>{formatMoney(String(profitabilityQuery.data.total_direct_expenses ?? "0"))}</strong>
              </span>
              <span className="money" style={{ fontWeight: 700 }}>
                Gross Profit {formatMoney(String(profitabilityQuery.data.total_gross_profit ?? "0"))}
                {profitabilityQuery.data.overall_margin_pct
                  ? ` (${String(profitabilityQuery.data.overall_margin_pct)})`
                  : ""}
              </span>
            </div>
          )}
          {profitabilityQuery.data && <small className="cell-muted">
            {parseDecimal(String(profitabilityQuery.data.gl_direct_labor_pool ?? 0)) > 0 ? "Payroll" : "Estimated crew cost"} · {formatMoney(String(profitabilityQuery.data.crew_hourly_rate_used))}/hour
            {" · "}{parseDecimal(String(profitabilityQuery.data.gl_fuel_pool ?? 0)) > 0 ? "Fuel" : "Estimated mileage"} · {formatMoney(String(profitabilityQuery.data.mileage_rate_used))}/mile
          </small>}
          <div className="table-wrap">
            <table className="data-table stack-on-phone">
              <thead>
                <tr>
                  <th>Customer / Property</th>
                  <th className="align-right">Visits</th>
                  <th className="align-right">Revenue</th>
                  <th className="align-right">Total Cost</th>
                  <th className="align-right">Gross Profit</th>
                  <th className="align-right">Margin</th>
                </tr>
              </thead>
              <tbody>
                {profRows.length === 0 ? (
                  <tr>
                    <td colSpan={6} style={{ textAlign: "center", color: "var(--text-muted)", padding: 14 }}>
                      {liveAuthenticated
                        ? "No billed service jobs in selected date window."
                        : "Connect to your workspace to view job & neighborhood profitability."}
                    </td>
                  </tr>
                ) : (
                  profRows.map((row, idx) => (
                    <tr key={`${String(row.customer_id ?? idx)}-${String(row.property_id ?? idx)}`}>
                      <td>
                        <div style={{ fontWeight: 600 }}>{String(row.customer_name ?? "Customer")}</div>
                        <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                          {String(row.property_or_job_label ?? "")}
                        </div>
                      </td>
                      <td data-label="Visits" className="align-right mono num">{String(row.completed_visits ?? 0)}</td>
                      <td data-label="Revenue" className="align-right money">{formatMoney(String(row.revenue ?? "0"))}</td>
                      <td data-label="Total Cost" className="align-right money">{formatMoney(String(row.total_cost ?? "0"))}</td>
                      <td data-label="Gross Profit" className="align-right money" style={{ fontWeight: 700 }}>
                        {formatMoney(String(row.gross_profit ?? "0"))}
                      </td>
                      <td data-label="Margin" className="align-right mono">
                        {row.gross_margin_pct ? String(row.gross_margin_pct) : "—"}
                      </td>
                    </tr>
                  ))
                )}
              </tbody>
            </table>
          </div>
        </div>
      </div>

      {/* Customer & Property Upsert Drawer */}
      <DrawerModal
        open={customerDrawerOpen}
        onClose={() => setCustomerDrawerOpen(false)}
        title="New service customer"
        width="lg"
        testId="service-customer-drawer"
        footer={
          <>
            <button type="button" className="btn" onClick={() => setCustomerDrawerOpen(false)}>
              Cancel
            </button>
            <button
              type="submit"
              form="service-customer-form"
              className="btn btn-primary"
              disabled={submitting}
            >
              {submitting ? "Saving…" : "Save customer"}
            </button>
          </>
        }
      >
        <form
          id="service-customer-form"
          onSubmit={(e) => void handleUpsertCustomer(e)}
          style={{ display: "flex", flexDirection: "column", gap: 10 }}
        >
          <div className="form-grid">
            <div className="field">
              <label htmlFor="crm-cust-name">Customer name</label>
              <input
                id="crm-cust-name"
                className="input"
                placeholder="e.g. Oakridge HOA / Sarah Miller"
                value={custName}
                onChange={(e) => setCustName(e.target.value)}
                required
              />
            </div>
            <div className="field">
              <label htmlFor="crm-cust-email">Email</label>
              <input
                id="crm-cust-email"
                type="email"
                className="input"
                value={custEmail}
                onChange={(e) => setCustEmail(e.target.value)}
              />
            </div>
            <div className="field">
              <label htmlFor="crm-cust-phone">Phone</label>
              <input
                id="crm-cust-phone"
                className="input"
                value={custPhone}
                onChange={(e) => setCustPhone(e.target.value)}
              />
            </div>
          </div>

          <div className="form-grid">
            <div className="field">
              <label htmlFor="crm-prop-label">Property name</label>
              <input
                id="crm-prop-label"
                className="input"
                placeholder="e.g. Home, Front office"
                value={propLabel}
                onChange={(e) => setPropLabel(e.target.value)}
              />
            </div>
            <div className="field">
              <label htmlFor="crm-tax-zone">Sales tax zone</label>
              <select
                id="crm-tax-zone"
                className="select mono"
                value={custTaxZone}
                onChange={(e) => {
                  const zone = e.target.value;
                  setCustTaxZone(zone);
                  const preset = LOCAL_JURISDICTION_PRESETS.find((p) => p.id === zone);
                  if (preset) {
                    setPropState((prev) => prev || preset.state);
                    setPropCity((prev) => prev || preset.city);
                  }
                }}
              >
                <option value="">No tax zone selected</option>
                {LOCAL_JURISDICTION_PRESETS.map((p) => (
                  <option key={p.id} value={p.id}>
                    {p.id} — {p.city}, {p.state} ({p.combinedRatePct.toFixed(3)}%)
                  </option>
                ))}
                {US_STATES_TAX_TABLE.map((s) => (
                  <option key={s.code} value={s.code}>
                    {s.code} — {s.name} ({s.defaultRatePct.toFixed(2)}%)
                  </option>
                ))}
              </select>
            </div>
          </div>

          <div className="form-grid">
            <div className="field">
              <label htmlFor="crm-street">Property street</label>
              <input
                id="crm-street"
                className="input"
                value={propStreet}
                onChange={(e) => setPropStreet(e.target.value)}
              />
            </div>
            <div className="field">
              <label htmlFor="crm-city">City</label>
              <input
                id="crm-city"
                className="input"
                value={propCity}
                onChange={(e) => setPropCity(e.target.value)}
              />
            </div>
            <div className="field">
              <label htmlFor="crm-state">State</label>
              <input
                id="crm-state"
                className="input mono"
                value={propState}
                onChange={(e) => setPropState(e.target.value)}
              />
            </div>
            <div className="field">
              <label htmlFor="crm-zip">ZIP</label>
              <input
                id="crm-zip"
                className="input mono"
                value={propZip}
                onChange={(e) => setPropZip(e.target.value)}
              />
            </div>
          </div>

          <div className="form-grid">
            <div className="field">
              <label htmlFor="crm-gate">Gate code</label>
              <input
                id="crm-gate"
                className="input mono"
                placeholder="e.g. #4419"
                value={propGateCode}
                onChange={(e) => setPropGateCode(e.target.value)}
              />
            </div>
            <div className="field">
              <label htmlFor="crm-sqft">Lot size (sq ft)</label>
              <input
                id="crm-sqft"
                className="input mono num"
                value={propSqft}
                onChange={(e) => setPropSqft(e.target.value)}
              />
            </div>
            <div className="field">
              <label htmlFor="crm-mow-ht">Mowing height (in)</label>
              <input
                id="crm-mow-ht"
                className="input mono num"
                value={propMowHeight}
                onChange={(e) => setPropMowHeight(e.target.value)}
              />
            </div>
            <label style={{ display: "flex", alignItems: "center", gap: 6, marginTop: 18 }}>
              <input
                type="checkbox"
                checked={propDogWarning}
                onChange={(e) => setPropDogWarning(e.target.checked)}
              />
              <span>Dog on the property</span>
            </label>
          </div>

          <div className="field">
            <label htmlFor="crm-prop-notes">Notes for the crew</label>
            <input
              id="crm-prop-notes"
              className="input"
              placeholder="Latch side gate tight; trim around irrigation heads"
              value={propNotes}
              onChange={(e) => setPropNotes(e.target.value)}
            />
          </div>

          <label style={{ display: "flex", alignItems: "center", gap: 6 }}>
            <input
              type="checkbox"
              checked={billToProperty}
              onChange={(e) => setBillToProperty(e.target.checked)}
              data-testid="crm-bill-to-property"
            />
            <span>Send invoices to the property address</span>
          </label>
          {!billToProperty && (
            <div className="form-grid">
              <div className="field">
                <label htmlFor="crm-bill-street">Billing street</label>
                <input
                  id="crm-bill-street"
                  className="input"
                  value={billStreet}
                  onChange={(e) => setBillStreet(e.target.value)}
                />
              </div>
              <div className="field">
                <label htmlFor="crm-bill-city">City</label>
                <input
                  id="crm-bill-city"
                  className="input"
                  value={billCity}
                  onChange={(e) => setBillCity(e.target.value)}
                />
              </div>
              <div className="field">
                <label htmlFor="crm-bill-state">State</label>
                <input
                  id="crm-bill-state"
                  className="input"
                  value={billState}
                  onChange={(e) => setBillState(e.target.value)}
                />
              </div>
              <div className="field">
                <label htmlFor="crm-bill-zip">ZIP</label>
                <input
                  id="crm-bill-zip"
                  className="input"
                  value={billZip}
                  onChange={(e) => setBillZip(e.target.value)}
                />
              </div>
            </div>
          )}
        </form>
      </DrawerModal>

      {booking && canManage && (
        <ScheduleVisit work={work} initialCadence="weekly"
          initialCustomerId={booking.customerId} initialPropertyId={booking.propertyId}
          onClose={() => setBooking(undefined)}
          onSaved={(_, visit) => {
            setBooking(undefined);
            calendar(visit);
          }}
        />
      )}
    </div>
  );
}
