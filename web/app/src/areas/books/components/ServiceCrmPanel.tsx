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
import { useAppState } from "../../../state/AppStateContext";
import { SearchSelect } from "./SearchSelect";

export interface LiveServiceCustomer {
  customer_id: string;
  name: string;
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

export interface LiveRouteVisit {
  visit_id: string;
  route_id: string;
  customer_id: string;
  property_id: string;
  visit_date: string;
  status: string;
  crew_id?: string;
  duration_minutes: number;
  mileage: string;
  notes?: string;
  billed_invoice_id?: string | null;
  add_on_lines: Array<{
    description: string;
    quantity: string;
    unit_price: string;
    taxable?: boolean;
  }>;
}

export interface LiveServiceRouteRaw {
  route_id: string;
  name: string;
  customer_id: string;
  property_id: string;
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
  routes: LiveServiceRouteRaw[];
  visits: LiveRouteVisit[];
}

function shiftIsoDays(iso: string, deltaDays: number): string {
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(iso);
  if (!m) return iso;
  const dt = new Date(Number(m[1]), Number(m[2]) - 1, Number(m[3]));
  dt.setDate(dt.getDate() + deltaDays);
  return `${dt.getFullYear()}-${String(dt.getMonth() + 1).padStart(2, "0")}-${String(dt.getDate()).padStart(2, "0")}`;
}

export function ServiceCrmPanel({ customers, routes, visits }: ServiceCrmPanelProps) {
  const { activeTenant, isLiveServerConnected, liveAuthenticated, pushToast, reportApiError } =
    useAppState();
  const queryClient = useQueryClient();
  const liveAuthed = liveAuthenticated;

  // Drawers
  const [customerDrawerOpen, setCustomerDrawerOpen] = useState(false);
  const [routeDrawerOpen, setRouteDrawerOpen] = useState(false);
  const [submitting, setSubmitting] = useState(false);
  const [attachingVisitId, setAttachingVisitId] = useState<string | null>(null);

  // Customer + Property form state
  const [custId, setCustId] = useState(() => `CUST-${Date.now().toString().slice(-4)}`);
  const [custName, setCustName] = useState("");
  const [custEmail, setCustEmail] = useState("");
  const [custPhone, setCustPhone] = useState("");
  const [custTaxZone, setCustTaxZone] = useState("KS-OVERLAND-PARK");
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

  // Recurring Route form state
  const [routeId, setRouteId] = useState(() => `RT-${Date.now().toString().slice(-4)}`);
  const [routeName, setRouteName] = useState("Weekly Turf Maintenance");
  const [routeCustId, setRouteCustId] = useState("");
  const [routePropId, setRoutePropId] = useState("PROP-01");
  const [routeCadence, setRouteCadence] = useState<"weekly" | "biweekly" | "monthly">("weekly");
  const [routeDayOfWeek, setRouteDayOfWeek] = useState(5);
  const [routeStartDate, setRouteStartDate] = useState(todayIsoDate);
  const [routePrice, setRoutePrice] = useState("75.00");
  const [routeTaxable, setRouteTaxable] = useState(true);
  const [routeCrew, setRouteCrew] = useState("CREW-1");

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
    enabled: liveAuthed,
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
      queryClient.invalidateQueries({ queryKey: ["books-routes", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["books-visits", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["books-service-profitability", activeTenant] }),
    ]);
  };

  const openNewCustomer = () => {
    setCustId(`CUST-${Date.now().toString().slice(-4)}`);
    setCustName("");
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
      customer_id: custId.trim() || `CUST-${Date.now().toString().slice(-4)}`,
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

    if (!isLiveServerConnected) {
      pushToast({ tone: "info", title: "Connect to your company to save customers" });
      setCustomerDrawerOpen(false);
      return;
    }

    setSubmitting(true);
    try {
      await bomcadApi.booksOp(activeTenant, "books.service.customers.upsert", payload);
      await invalidateCrm();
      setRouteCustId(payload.customer_id);
      setRoutePropId(payload.properties[0].property_id);
      pushToast({ tone: "ok", title: `Saved ${payload.name}` });
      setCustomerDrawerOpen(false);
    } catch (err) {
      reportApiError("Save service customer", err);
    } finally {
      setSubmitting(false);
    }
  };

  const handleUpsertRoute = async (e: React.FormEvent) => {
    e.preventDefault();
    const chosenCustomerId = routeCustId.trim() || customers[0]?.customer_id || "CUST-001";
    const payload = {
      route_id: routeId.trim() || `RT-${Date.now().toString().slice(-4)}`,
      name: routeName.trim() || "Recurring Service Route",
      customer_id: chosenCustomerId,
      property_id: routePropId.trim() || "PROP-01",
      cadence: routeCadence,
      day_of_week: Math.max(1, Math.min(31, Number(routeDayOfWeek) || 5)),
      start_date: routeStartDate,
      next_due_date: routeStartDate,
      price: parseDecimal(routePrice).toFixed(2),
      taxable: routeTaxable,
      assigned_crew_id: routeCrew.trim() || "CREW-1",
      active: true,
    };

    if (!isLiveServerConnected) {
      pushToast({ tone: "info", title: "Not saved", detail: "Bomcad isn't connected to your company." });
      setRouteDrawerOpen(false);
      return;
    }

    setSubmitting(true);
    try {
      await bomcadApi.booksOp(activeTenant, "books.service.routes.upsert", payload);
      await invalidateCrm();
      pushToast({
        tone: "ok",
        title: `Saved the ${payload.name} route`,
        detail: `${payload.cadence} · ${formatMoney(payload.price)} · Crew ${payload.assigned_crew_id}`,
      });
      setRouteDrawerOpen(false);
    } catch (err) {
      reportApiError("Save recurring route", err);
    } finally {
      setSubmitting(false);
    }
  };

  const handleRainoutShiftDay = async () => {
    if (routes.length === 0) {
      pushToast({ tone: "warn", title: "No recurring routes loaded to reschedule" });
      return;
    }
    if (!isLiveServerConnected) {
      pushToast({ tone: "info", title: "Not saved", detail: "Bomcad isn't connected to your company." });
      return;
    }
    setSubmitting(true);
    try {
      for (const r of routes) {
        await bomcadApi.booksOp(activeTenant, "books.service.routes.upsert", {
          route_id: r.route_id,
          name: r.name,
          customer_id: r.customer_id,
          property_id: r.property_id,
          cadence: r.cadence || "weekly",
          day_of_week: Math.min(7, (r.day_of_week % 7) + 1),
          start_date: r.start_date || todayIsoDate(),
          next_due_date: shiftIsoDays(r.next_due_date || todayIsoDate(), 1),
          price: parseDecimal(r.price).toFixed(2),
          taxable: Boolean(r.taxable),
          assigned_crew_id: r.assigned_crew_id || "CREW-1",
          active: true,
        });
      }
      await invalidateCrm();
      pushToast({
        tone: "ok",
        title: `Rainout Shift Day: moved ${countOf(routes.length, "route")} forward +1 day`,
        detail: "Rescheduled upcoming route dates forward by one day.",
      });
    } catch (err) {
      reportApiError("Rainout shift routes", err);
    } finally {
      setSubmitting(false);
    }
  };

  /** Attaches a proof-of-service photo to a visit. */
  const handleAttachVisitProofPhoto = async (visitId: string, file: File | null) => {
    if (!file) return;
    setAttachingVisitId(visitId);
    try {
      const contentBase64 = await fileToBase64(file);
      if (isLiveServerConnected) {
        await bomcadApi.booksOp(activeTenant, "books.service.visits.attach_photo", {
          visit_id: visitId,
          filename: file.name,
          mime_type: file.type || "image/jpeg",
          content_base64: contentBase64,
        });
        await queryClient.invalidateQueries({ queryKey: ["books-visits", activeTenant] });
      }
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
      {/* Action Bar */}
      <div className="card">
        <div className="card-header">
          <h2 className="card-title">
            <Users size={14} />
            <span>Service Customers, Properties & Recurring Routes ({countOf(customers.length, "customer")})</span>
          </h2>
          <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
            <button
              type="button"
              className="btn btn-primary"
              onClick={openNewCustomer}
              data-testid="add-service-customer-btn"
            >
              <Plus size={12} />
              <span>Add Customer / Property</span>
            </button>
            <button
              type="button"
              className="btn"
              onClick={() => {
                setRouteId(`RT-${Date.now().toString().slice(-4)}`);
                if (!routeCustId && customers[0]) {
                  setRouteCustId(customers[0].customer_id);
                  setRoutePropId(customers[0].properties[0]?.property_id ?? "PROP-01");
                }
                setRouteDrawerOpen(true);
              }}
              data-testid="add-recurring-route-btn"
            >
              <Plus size={12} />
              <span>Add Recurring Route</span>
            </button>
            <button
              type="button"
              className="btn"
              disabled={submitting || routes.length === 0}
              onClick={() => void handleRainoutShiftDay()}
            >
              <CalendarClock size={12} />
              <span>Rainout Shift Day (+1d)</span>
            </button>
          </div>
        </div>
        <div className="table-wrap">
          <table className="data-table stack-on-phone">
            <thead>
              <tr>
                <th>Customer</th>
                <th>Property & Address</th>
                <th>Tax Zone</th>
                <th>Field Access & Turf Notes</th>
              </tr>
            </thead>
            <tbody>
              {customers.length === 0 ? (
                <tr>
                  <td colSpan={4} style={{ textAlign: "center", color: "var(--text-muted)", padding: 14 }}>
                    No service customers registered yet — click Add Customer / Property to begin.
                  </td>
                </tr>
              ) : (
                customers.flatMap((c) => {
                  const propsList =
                    c.properties.length > 0
                      ? c.properties
                      : [{ property_id: "DEFAULT", label: "Primary Site" }];
                  return propsList.map((p) => (
                    <tr key={`${c.customer_id}-${p.property_id}`}>
                      <td>
                        <div style={{ fontWeight: 600 }}>{c.name}</div>
                        <div className="mono" style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                          {c.customer_id}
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
                      <td data-label="Field Access & Turf Notes">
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
                    </tr>
                  ));
                })
              )}
            </tbody>
          </table>
        </div>
      </div>

      {/* Persisted Visit History with C7 Proof Photo Attach */}
      <div className="card">
        <div className="card-header">
          <h2 className="card-title">Recorded Field Visit History ({visits.length})</h2>
        </div>
        <div className="table-wrap">
          <table className="data-table stack-on-phone">
            <thead>
              <tr>
                <th>Date</th>
                <th>Route</th>
                <th>Status</th>
                <th className="align-right">Add-Ons</th>
                <th>Invoice</th>
                <th className="align-right">Proof Photo</th>
              </tr>
            </thead>
            <tbody>
              {visits.length === 0 ? (
                <tr>
                  <td colSpan={7} style={{ textAlign: "center", color: "var(--text-muted)", padding: 14 }}>
                    No visits logged yet.
                  </td>
                </tr>
              ) : (
                visits.map((v) => {
                  const addOnTotal = v.add_on_lines.reduce(
                    (s, l) => s + parseDecimal(l.quantity) * parseDecimal(l.unit_price),
                    0,
                  );
                  return (
                    <tr key={v.visit_id}>
                      <td className="mono date-cell">{v.visit_date}</td>
                      <td data-label="Route">{routes.find((r) => r.route_id === v.route_id)?.name ?? "Route"}</td>
                      <td data-label="Status">
                        <span className={`status-signal ${v.status === "completed" ? "ok" : "neutral"}`}>
                          <span className="dot" />
                          <span>
                            {v.status === "completed"
                              ? "Done"
                              : v.status === "skipped_rain"
                                ? "Rained out"
                                : "Skipped, gate locked"}
                          </span>
                        </span>
                      </td>
                      <td data-label="Add-Ons" className="align-right money">
                        {addOnTotal > 0 ? formatMoney(addOnTotal) : "—"}
                      </td>
                      <td data-label="Invoice" className="mono">
                        {v.billed_invoice_id ? v.billed_invoice_id : <span className="cell-muted">Not billed yet</span>}
                      </td>
                      <td data-label="Proof Photo" className="align-right">
                        <label className="btn btn-ghost" style={{ cursor: "pointer" }}>
                          <Camera size={12} />
                          <span>{attachingVisitId === v.visit_id ? "Uploading…" : "Attach Proof"}</span>
                          <input
                            type="file"
                            accept="image/*"
                            hidden
                            onChange={(e) => {
                              const file = e.target.files?.[0] ?? null;
                              e.currentTarget.value = "";
                              void handleAttachVisitProofPhoto(v.visit_id, file);
                            }}
                          />
                        </label>
                      </td>
                    </tr>
                  );
                })
              )}
            </tbody>
          </table>
        </div>
      </div>

      {/* Job & Neighborhood Profitability */}
      <div className="card" data-testid="service-profitability-card">
        <div className="card-header">
          <h2 className="card-title">
            <TrendingUp size={14} />
            <span>Job & Neighborhood Profitability</span>
          </h2>
          <div style={{ display: "flex", gap: 6, alignItems: "center" }}>
            <input
              type="date"
              aria-label="Profitability from date"
              className="input mono"
              value={profFrom}
              onChange={(e) => setProfFrom(e.target.value)}
            />
            <span style={{ color: "var(--text-muted)" }}>to</span>
            <input
              type="date"
              aria-label="Profitability to date"
              className="input mono"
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
                  ? ` (${String(profitabilityQuery.data.overall_margin_pct)}%)`
                  : ""}
              </span>
            </div>
          )}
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
                      {liveAuthed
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
                        {row.gross_margin_pct ? `${String(row.gross_margin_pct)}%` : "—"}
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

      {/* Recurring Route Upsert Drawer */}
      <DrawerModal
        open={routeDrawerOpen}
        onClose={() => setRouteDrawerOpen(false)}
        title="Add / Update Recurring Service Route"
        subtitle="Links a customer property to a weekly, biweekly, or monthly billing and crew schedule"
        width="md"
        testId="service-route-drawer"
        footer={
          <>
            <button type="button" className="btn" onClick={() => setRouteDrawerOpen(false)}>
              Cancel
            </button>
            <button
              type="submit"
              form="service-route-form"
              className="btn btn-primary"
              disabled={submitting}
            >
              {submitting ? "Saving…" : "Save Recurring Route"}
            </button>
          </>
        }
      >
        <form
          id="service-route-form"
          onSubmit={(e) => void handleUpsertRoute(e)}
          style={{ display: "flex", flexDirection: "column", gap: 10 }}
        >
          <div className="form-grid">
            <div className="field">
              <label htmlFor="rt-name">Route Name</label>
              <input
                id="rt-name"
                className="input"
                value={routeName}
                onChange={(e) => setRouteName(e.target.value)}
                required
              />
            </div>
            <div className="field">
              <label htmlFor="rt-cust">Customer &amp; property</label>
              <SearchSelect
                id="rt-cust"
                value={routeCustId && routePropId ? `${routeCustId}::${routePropId}` : ""}
                onChange={(next) => {
                  const [cust, prop] = next.split("::");
                  setRouteCustId(cust ?? "");
                  setRoutePropId(prop ?? "");
                }}
                options={customers.flatMap((c) =>
                  c.properties.map((p) => ({
                    value: `${c.customer_id}::${p.property_id}`,
                    label: c.name,
                    detail: [p.label, p.street, p.city].filter(Boolean).join(" · "),
                  })),
                )}
                placeholder="Search by customer or address…"
                emptyText="Add a customer and property first"
                required
                testId="route-customer-property"
              />
            </div>
          </div>

          <div className="form-grid">
            <div className="field">
              <label htmlFor="rt-cadence">Cadence</label>
              <select
                id="rt-cadence"
                className="select"
                value={routeCadence}
                onChange={(e) =>
                  setRouteCadence(
                    e.target.value === "biweekly"
                      ? "biweekly"
                      : e.target.value === "monthly"
                        ? "monthly"
                        : "weekly",
                  )
                }
              >
                <option value="weekly">Weekly</option>
                <option value="biweekly">Biweekly</option>
                <option value="monthly">Monthly</option>
              </select>
            </div>
            <div className="field">
              <label htmlFor="rt-dow">Day of Week (1=Mon..7=Sun)</label>
              <input
                id="rt-dow"
                type="number"
                min={1}
                max={31}
                className="input mono num"
                value={routeDayOfWeek}
                onChange={(e) => setRouteDayOfWeek(Number(e.target.value) || 1)}
              />
            </div>
            <div className="field">
              <label htmlFor="rt-start">Start / Next Due Date</label>
              <input
                id="rt-start"
                type="date"
                className="input mono"
                value={routeStartDate}
                onChange={(e) => setRouteStartDate(e.target.value)}
              />
            </div>
            <div className="field">
              <label htmlFor="rt-price">Rate per Visit ($)</label>
              <input
                id="rt-price"
                className="input mono num"
                value={routePrice}
                onChange={(e) => setRoutePrice(e.target.value)}
                required
              />
            </div>
            <div className="field">
              <label htmlFor="rt-crew">Assigned Crew</label>
              <input
                id="rt-crew"
                className="input mono"
                value={routeCrew}
                onChange={(e) => setRouteCrew(e.target.value)}
              />
            </div>
            <label style={{ display: "flex", alignItems: "center", gap: 6, marginTop: 18 }}>
              <input
                type="checkbox"
                checked={routeTaxable}
                onChange={(e) => setRouteTaxable(e.target.checked)}
              />
              <span>Service Taxable in Property Zone</span>
            </label>
          </div>
        </form>
      </DrawerModal>
    </div>
  );
}
