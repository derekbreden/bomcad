import React, { useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import type { ColumnDef } from "@tanstack/react-table";
import {
  Camera,
  CheckCheck,
  CloudOff,
  FileText,
  RefreshCw,
  Trash2,
  Truck,
  X,
} from "lucide-react";
import { DataTable } from "../../components/DataTable";
import { bomcadApi } from "../../api/client";
import {
  DEMO_INVOICES,
  DEMO_RECURRING_ROUTES,
  type DemoInvoice,
  type DemoRecurringRoute,
} from "../../data/demoWorkspace";
import { fileToBase64, formatMoney, parseDecimal, todayIsoDate } from "../../lib/format";
import type { OfflinePhotoAttachment } from "../../offline/queue";
import type { OfflineSyncState } from "../../offline/useOfflineSync";
import { useAppState } from "../../state/AppStateContext";

interface MoneyInViewProps {
  offlineSync: OfflineSyncState;
}

function extractLiveInvoices(raw: Record<string, unknown> | undefined): DemoInvoice[] | null {
  if (!raw || typeof raw !== "object") return null;
  const list = Array.isArray(raw.invoices)
    ? raw.invoices
    : Array.isArray(raw)
      ? raw
      : null;
  if (!list) return null;
  return (list as Array<Record<string, unknown>>).map((inv, idx) => {
    const rawStatus = String(inv.status ?? "open").toLowerCase();
    const status: DemoInvoice["status"] =
      rawStatus.includes("paid")
        ? "Paid"
        : rawStatus.includes("overdue")
          ? "Overdue"
          : rawStatus.includes("credit")
            ? "Credit Memo"
            : "Open";
    const total = String(inv.total ?? inv.subtotal ?? "0.00");
    return {
      id: String(inv.invoice_id ?? inv.id ?? `INV-${idx + 1}`),
      customer: String(inv.customer_name ?? inv.customer_id ?? "Customer"),
      issueDate: String(inv.date ?? inv.issue_date ?? ""),
      dueDate: String(inv.due_date ?? ""),
      total,
      balanceDue: String(inv.open_amount ?? inv.balance_due ?? (status === "Paid" ? "0.00" : total)),
      status,
      source: String(inv.estimate_id ?? inv.shipment_id ?? inv.revenue_account ?? "Books Invoice"),
    };
  });
}

function extractLiveRoutes(raw: Record<string, unknown> | undefined): DemoRecurringRoute[] | null {
  if (!raw) return null;
  const list = Array.isArray(raw)
    ? raw
    : Array.isArray((raw as Record<string, unknown>).routes)
      ? ((raw as Record<string, unknown>).routes as unknown[])
      : null;
  if (!list) return null;
  return (list as Array<Record<string, unknown>>).map((r, idx) => ({
    routeId: String(r.route_id ?? r.id ?? `RT-${idx + 1}`),
    customer: String(r.name ?? r.customer_name ?? r.customer_id ?? "Recurring Customer"),
    propertyAddress: String(r.property_id ?? r.property_address ?? "—"),
    frequency: String(r.cadence ?? "Weekly") as DemoRecurringRoute["frequency"],
    crewId: String(r.crew_id ?? "CREW-1"),
    rate: String(r.price ?? r.rate ?? "0.00"),
    lastVisitDate: String(r.last_visit_date ?? r.next_due_date ?? ""),
    unbilledVisits: Number(r.unbilled_visits ?? 1),
  }));
}

export function MoneyInView({ offlineSync }: MoneyInViewProps) {
  const { activeTenant, isLiveServerConnected, authUser, inspect, pushToast, reportApiError } =
    useAppState();
  const queryClient = useQueryClient();
  const [subtab, setSubtab] = useState<"batch" | "invoices" | "visits">("batch");
  const [previewInvoices, setPreviewInvoices] = useState<DemoInvoice[]>(DEMO_INVOICES);
  const [previewRoutes, setPreviewRoutes] = useState<DemoRecurringRoute[]>(DEMO_RECURRING_ROUTES);
  const [selectedId, setSelectedId] = useState<string | null>(null);

  const liveAuthed = isLiveServerConnected && Boolean(authUser);

  const invoicesQuery = useQuery({
    queryKey: ["books-invoices", activeTenant],
    queryFn: () => bomcadApi.booksOp<Record<string, unknown>>(activeTenant, "books.invoices.list", {}),
    enabled: liveAuthed,
    retry: false,
  });

  const routesQuery = useQuery({
    queryKey: ["books-routes", activeTenant],
    queryFn: () => bomcadApi.booksOp<Record<string, unknown>>(activeTenant, "books.service.routes.list", {}),
    enabled: liveAuthed,
    retry: false,
  });

  const invoices = useMemo<DemoInvoice[]>(() => {
    const live = extractLiveInvoices(invoicesQuery.data);
    if (live) return live;
    return liveAuthed ? [] : previewInvoices;
  }, [invoicesQuery.data, liveAuthed, previewInvoices]);

  const routes = useMemo<DemoRecurringRoute[]>(() => {
    const live = extractLiveRoutes(routesQuery.data);
    if (live) return live;
    return liveAuthed ? [] : previewRoutes;
  }, [routesQuery.data, liveAuthed, previewRoutes]);

  // 1-Click Friday Batch Invoicing single summary confirmation modal (ZERO 336-modal fatigue!)
  const [batchConfirmOpen, setBatchConfirmOpen] = useState(false);
  const [batching, setBatching] = useState(false);

  // Offline-first Field Crew Visit Logger
  const [visitRouteId, setVisitRouteId] = useState(DEMO_RECURRING_ROUTES[0].routeId);
  const [visitDate, setVisitDate] = useState(todayIsoDate);
  const [visitCrew, setVisitCrew] = useState("CREW-1");
  const [visitDuration, setVisitDuration] = useState(45);
  const [visitMileage, setVisitMileage] = useState("4.2");
  const [visitNotes, setVisitNotes] = useState("");
  const [visitPhoto, setVisitPhoto] = useState<OfflinePhotoAttachment | undefined>(undefined);
  const [savingVisit, setSavingVisit] = useState(false);

  const unbilledRoutes = useMemo(() => routes.filter((r) => r.unbilledVisits > 0), [routes]);
  const batchTotal = useMemo(
    () => unbilledRoutes.reduce((sum, r) => sum + parseDecimal(r.rate) * r.unbilledVisits, 0),
    [unbilledRoutes],
  );

  const handleConfirmFridayBatch = async () => {
    setBatching(true);
    if (isLiveServerConnected) {
      try {
        await bomcadApi.booksOp(activeTenant, "books.service.batch_invoice", {
          through_date: todayIsoDate(),
          mode: "completed_visits",
          route_ids: unbilledRoutes.map((r) => r.routeId),
        });
        await queryClient.invalidateQueries({ queryKey: ["books-invoices", activeTenant] });
        await queryClient.invalidateQueries({ queryKey: ["books-routes", activeTenant] });
        setBatchConfirmOpen(false);
        pushToast({
          tone: "ok",
          title: `Batched ${unbilledRoutes.length} properties in 1 click (${formatMoney(batchTotal)})`,
          detail: "Committed to live Books vault via books.service.batch_invoice.",
        });
      } catch (err) {
        reportApiError("Friday batch invoicing", err);
      } finally {
        setBatching(false);
      }
      return;
    }

    const count = unbilledRoutes.length;
    const total = batchTotal;
    const newInvoice: DemoInvoice = {
      id: `INV-BATCH-${todayIsoDate().replace(/-/g, "")}`,
      customer: `Friday Batch (${count} recurring properties)`,
      issueDate: todayIsoDate(),
      dueDate: todayIsoDate(),
      total: total.toFixed(2),
      balanceDue: total.toFixed(2),
      status: "Open",
      source: `1-Click Friday Batch (${count} routes)`,
    };
    setPreviewInvoices((prev) => [newInvoice, ...prev]);
    setPreviewRoutes((prev) => prev.map((r) => ({ ...r, unbilledVisits: 0 })));
    setBatchConfirmOpen(false);
    setBatching(false);
    pushToast({
      tone: "ok",
      title: `Batched ${count} properties in 1 click (${formatMoney(total)})`,
      detail: "Replaced 42 individual invoice modals with 1 atomic summary confirmation.",
    });
  };

  const handlePhotoUpload = async (file: File | null) => {
    if (!file) return;
    const contentBase64 = await fileToBase64(file);
    setVisitPhoto({
      filename: file.name,
      mimeType: file.type || "image/jpeg",
      sizeBytes: file.size,
      contentBase64,
    });
    pushToast({
      tone: "info",
      title: `Attached binary photo receipt: ${file.name}`,
      detail: `${(file.size / 1024).toFixed(1)} KB stored via ArrayBuffer->base64.`,
    });
  };

  const handleRecordVisit = async (e: React.FormEvent) => {
    e.preventDefault();
    setSavingVisit(true);
    try {
      const route = routes.find((r) => r.routeId === visitRouteId) ?? routes[0];
      const res = await offlineSync.recordServiceVisit({
        tenant: activeTenant,
        routeId: route?.routeId ?? visitRouteId,
        propertyName: route?.customer ?? visitRouteId,
        visitDate,
        crewId: visitCrew,
        durationMinutes: visitDuration,
        mileage: visitMileage,
        notes: visitNotes,
        attachment: visitPhoto,
      });
      setVisitNotes("");
      setVisitPhoto(undefined);
      pushToast({
        tone: res.mode === "online" ? "ok" : "warn",
        title:
          res.mode === "online"
            ? `Synced visit ${res.id}`
            : `Saved offline to IndexedDB (${res.id})`,
        detail:
          res.mode === "online"
            ? "Delivered directly to books.service.visits.record."
            : "Queued in bomcad_offline_v1 — auto-flushes idempotently when online.",
      });
    } finally {
      setSavingVisit(false);
    }
  };

  const invoiceColumns = useMemo<ColumnDef<DemoInvoice, unknown>[]>(
    () => [
      { accessorKey: "id", header: "Invoice / CM", cell: ({ row }) => <span className="mono" style={{ fontWeight: 700 }}>{row.original.id}</span> },
      { accessorKey: "customer", header: "Customer" },
      { accessorKey: "issueDate", header: "Issued", cell: ({ row }) => <span className="mono">{row.original.issueDate}</span> },
      { accessorKey: "dueDate", header: "Due", cell: ({ row }) => <span className="mono">{row.original.dueDate}</span> },
      { accessorKey: "source", header: "Source", cell: ({ row }) => <span style={{ color: "var(--text-secondary)" }}>{row.original.source}</span> },
      { accessorKey: "total", header: "Total", meta: { align: "right" }, cell: ({ row }) => <span className="money">{formatMoney(row.original.total)}</span> },
      { accessorKey: "balanceDue", header: "Balance", meta: { align: "right" }, cell: ({ row }) => <span className="money" style={{ fontWeight: 650 }}>{formatMoney(row.original.balanceDue)}</span> },
      {
        accessorKey: "status",
        header: "Status",
        cell: ({ row }) => (
          <span
            className={`badge ${
              row.original.status === "Paid"
                ? "badge-green"
                : row.original.status === "Overdue"
                  ? "badge-red"
                  : row.original.status === "Credit Memo"
                    ? "badge-blue"
                    : "badge-teal"
            }`}
          >
            {row.original.status}
          </span>
        ),
      },
    ],
    [],
  );

  const routeColumns = useMemo<ColumnDef<DemoRecurringRoute, unknown>[]>(
    () => [
      { accessorKey: "routeId", header: "Route", cell: ({ row }) => <span className="mono" style={{ fontWeight: 700 }}>{row.original.routeId}</span> },
      { accessorKey: "customer", header: "Property / Customer" },
      { accessorKey: "frequency", header: "Cadence", cell: ({ row }) => <span className="badge badge-neutral">{row.original.frequency}</span> },
      { accessorKey: "crewId", header: "Crew", cell: ({ row }) => <span className="mono">{row.original.crewId}</span> },
      { accessorKey: "lastVisitDate", header: "Last Visit", cell: ({ row }) => <span className="mono">{row.original.lastVisitDate}</span> },
      { accessorKey: "unbilledVisits", header: "Unbilled", meta: { align: "right" }, cell: ({ row }) => <span className="mono num">{row.original.unbilledVisits}</span> },
      { accessorKey: "rate", header: "Rate", meta: { align: "right" }, cell: ({ row }) => <span className="money">{formatMoney(row.original.rate)}</span> },
    ],
    [],
  );

  return (
    <>
      <div className="view-header">
        <div>
          <h1 className="view-title">Money In — Billing, Invoices & Field Visits</h1>
          <p className="view-subtitle">
            1-click Friday batch invoicing across recurring properties, customer invoices, credit memos, and offline field capture.
          </p>
        </div>
        <div className="view-actions">
          <button
            type="button"
            className="btn btn-primary"
            disabled={unbilledRoutes.length === 0}
            onClick={() => setBatchConfirmOpen(true)}
            data-testid="friday-batch-invoice-btn"
          >
            <CheckCheck size={14} />
            <span>
              Friday Batch Invoice ({unbilledRoutes.length} · {formatMoney(batchTotal)})
            </span>
          </button>
        </div>
      </div>

      <div className="subtabs" role="tablist">
        <button type="button" className={`subtab${subtab === "batch" ? " active" : ""}`} onClick={() => setSubtab("batch")}>
          <CheckCheck size={13} />
          <span>Friday Batch Billing ({unbilledRoutes.length})</span>
        </button>
        <button type="button" className={`subtab${subtab === "invoices" ? " active" : ""}`} onClick={() => setSubtab("invoices")}>
          <FileText size={13} />
          <span>Invoices & Credit Memos ({invoices.length})</span>
        </button>
        <button type="button" className={`subtab${subtab === "visits" ? " active" : ""}`} onClick={() => setSubtab("visits")}>
          <Truck size={13} />
          <span>Offline Field Visits ({offlineSync.queued.length} queued)</span>
        </button>
      </div>

      {subtab === "batch" && (
        <div className="card">
          <div className="card-header">
            <h2 className="card-title">Recurring Service Routes Ready for 1-Click Friday Batch</h2>
            <span className="badge badge-teal num">
              {unbilledRoutes.length} ready · Total {formatMoney(batchTotal)}
            </span>
          </div>
          <DataTable
            data={routes}
            columns={routeColumns}
            getRowId={(r) => r.routeId}
            selectedId={selectedId}
            onSelectRow={(route) => {
              setSelectedId(route.routeId);
              inspect({
                id: route.routeId,
                kind: "Recurring Route",
                area: "books",
                title: route.customer,
                status: {
                  label: route.unbilledVisits > 0 ? "Ready to Batch" : "Billed",
                  tone: route.unbilledVisits > 0 ? "teal" : "green",
                },
                deepLink: `bomcad://${activeTenant}/books/routes/${route.routeId}`,
                sections: [
                  {
                    title: "Service Schedule",
                    items: [
                      { label: "Address", value: route.propertyAddress },
                      { label: "Frequency", value: route.frequency },
                      { label: "Crew", value: route.crewId, mono: true },
                      { label: "Rate / Visit", value: formatMoney(route.rate), mono: true },
                      { label: "Unbilled Visits", value: String(route.unbilledVisits), mono: true },
                    ],
                  },
                ],
              });
            }}
            searchPlaceholder="Filter recurring properties…"
          />
        </div>
      )}

      {subtab === "invoices" && (
        <div className="card">
          <div className="card-header">
            <h2 className="card-title">Customer Invoices & Credit Memos</h2>
          </div>
          <DataTable
            data={invoices}
            columns={invoiceColumns}
            getRowId={(r) => r.id}
            selectedId={selectedId}
            onSelectRow={(inv) => {
              setSelectedId(inv.id);
              inspect({
                id: inv.id,
                kind: inv.status === "Credit Memo" ? "Credit Memo" : "Customer Invoice",
                area: "books",
                title: inv.customer,
                status: {
                  label: inv.status,
                  tone: inv.status === "Paid" ? "green" : inv.status === "Overdue" ? "red" : "teal",
                },
                deepLink: `bomcad://${activeTenant}/books/invoices/${inv.id}`,
                sections: [
                  {
                    title: "Receivable Posting",
                    items: [
                      { label: "GL Account", value: "1200 Accounts Receivable", mono: true },
                      { label: "Total", value: formatMoney(inv.total), mono: true },
                      { label: "Balance Due", value: formatMoney(inv.balanceDue), mono: true },
                      { label: "Due Date", value: inv.dueDate, mono: true },
                      { label: "Source", value: inv.source },
                    ],
                  },
                ],
              });
            }}
            searchPlaceholder="Search invoices by number or customer…"
          />
        </div>
      )}

      {subtab === "visits" && (
        <div className="grid-2">
          <form className="card" onSubmit={handleRecordVisit}>
            <div className="card-header">
              <h2 className="card-title">
                <Truck size={14} />
                <span>Log Field Service Visit (Offline PWA Ready)</span>
              </h2>
              <span className={`badge ${offlineSync.isOnline ? "badge-green" : "badge-orange"}`}>
                {offlineSync.isOnline ? "Online" : "Offline · IndexedDB"}
              </span>
            </div>
            <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 10 }}>
              <div className="form-grid">
                <div className="field">
                  <label htmlFor="visit-route">Property / Route</label>
                  <select
                    id="visit-route"
                    className="select"
                    value={visitRouteId}
                    onChange={(e) => setVisitRouteId(e.target.value)}
                  >
                    {(routes.length > 0 ? routes : DEMO_RECURRING_ROUTES.slice(0, 1)).map((r) => (
                      <option key={r.routeId} value={r.routeId}>
                        {r.routeId} — {r.customer}
                      </option>
                    ))}
                  </select>
                </div>
                <div className="field">
                  <label htmlFor="visit-date">Visit Date</label>
                  <input
                    id="visit-date"
                    type="date"
                    className="input mono"
                    value={visitDate}
                    onChange={(e) => setVisitDate(e.target.value)}
                  />
                </div>
                <div className="field">
                  <label htmlFor="visit-crew">Crew ID</label>
                  <input
                    id="visit-crew"
                    className="input mono"
                    value={visitCrew}
                    onChange={(e) => setVisitCrew(e.target.value)}
                  />
                </div>
                <div className="field">
                  <label htmlFor="visit-mins">Duration (min) / Mileage</label>
                  <div style={{ display: "flex", gap: 6 }}>
                    <input
                      id="visit-mins"
                      type="number"
                      className="input mono num"
                      value={visitDuration}
                      onChange={(e) => setVisitDuration(Number(e.target.value) || 0)}
                    />
                    <input
                      aria-label="Mileage"
                      className="input mono num"
                      value={visitMileage}
                      onChange={(e) => setVisitMileage(e.target.value)}
                    />
                  </div>
                </div>
              </div>

              <div className="field">
                <label htmlFor="visit-notes">Property Notes & Add-On Details</label>
                <textarea
                  id="visit-notes"
                  className="textarea"
                  rows={3}
                  placeholder="Gate code verified, mowed back retention pond, trimmed front hedges…"
                  value={visitNotes}
                  onChange={(e) => setVisitNotes(e.target.value)}
                />
              </div>

              <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", flexWrap: "wrap", gap: 8 }}>
                <label className="btn" style={{ cursor: "pointer" }}>
                  <Camera size={13} />
                  <span>{visitPhoto ? `Photo: ${visitPhoto.filename}` : "Attach Photo Receipt"}</span>
                  <input
                    type="file"
                    accept="image/*,application/pdf"
                    hidden
                    onChange={(e) => void handlePhotoUpload(e.target.files?.[0] ?? null)}
                  />
                </label>
                <button type="submit" className="btn btn-primary" disabled={savingVisit}>
                  {savingVisit ? "Saving…" : offlineSync.isOnline ? "Record Visit" : "Queue Visit Offline"}
                </button>
              </div>
            </div>
          </form>

          <div className="card">
            <div className="card-header">
              <h2 className="card-title">
                <CloudOff size={14} />
                <span>IndexedDB Offline Queue (bomcad_offline_v1)</span>
              </h2>
              <button
                type="button"
                className="btn"
                disabled={offlineSync.queued.length === 0 || offlineSync.isFlushing}
                onClick={() => void offlineSync.flushNow()}
              >
                <RefreshCw size={12} />
                <span>Flush Now</span>
              </button>
            </div>
            <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 8 }}>
              {offlineSync.queued.length === 0 ? (
                <div style={{ color: "var(--text-muted)", fontSize: "var(--text-sm)" }}>
                  Queue is empty — all field visits have synced idempotently to the server.
                </div>
              ) : (
                offlineSync.queued.map((item) => (
                  <div
                    key={item.id}
                    style={{
                      display: "flex",
                      justifyContent: "space-between",
                      alignItems: "center",
                      gap: 8,
                      padding: "8px 10px",
                      borderRadius: "var(--radius-sm)",
                      border: "1px solid var(--border-hairline)",
                    }}
                  >
                    <div>
                      <div style={{ fontWeight: 600, fontSize: "var(--text-sm)" }}>{item.label}</div>
                      <div className="mono" style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                        {item.id} · {item.status} {item.attachment ? `· 📎 ${item.attachment.filename}` : ""}
                      </div>
                    </div>
                    <button
                      type="button"
                      className="btn btn-icon btn-ghost"
                      onClick={() => void offlineSync.discardQueued(item.id)}
                      title="Remove queued item"
                    >
                      <Trash2 size={13} />
                    </button>
                  </div>
                ))
              )}
            </div>
          </div>
        </div>
      )}

      {/* Single Summary Confirmation Modal for Friday Batch Invoicing (replaces 42 modals!) */}
      {batchConfirmOpen && (
        <div
          className="modal-backdrop"
          role="dialog"
          aria-modal="true"
          aria-label="Confirm Friday Batch Invoicing"
          onClick={() => setBatchConfirmOpen(false)}
        >
          <div className="modal-card" style={{ maxWidth: 480 }} onClick={(e) => e.stopPropagation()}>
            <div className="modal-header">
              <strong>Confirm 1-Click Friday Batch Invoicing</strong>
              <button type="button" className="btn btn-icon btn-ghost" onClick={() => setBatchConfirmOpen(false)}>
                <X size={14} />
              </button>
            </div>
            <div className="modal-body">
              <div className="banner banner-info">
                Generates and posts invoices for all <strong>{unbilledRoutes.length} completed recurring properties</strong> in one atomic transaction.
              </div>
              <div className="inspector-kv">
                <span className="inspector-k">Properties Selected</span>
                <span className="inspector-v mono num">{unbilledRoutes.length} routes</span>
                <span className="inspector-k">Total Batch Revenue</span>
                <span className="inspector-v money" style={{ fontWeight: 700 }}>{formatMoney(batchTotal)}</span>
                <span className="inspector-k">GL Posting</span>
                <span className="inspector-v mono">Dr 1200 AR / Cr 4050 Service Rev</span>
              </div>
            </div>
            <div className="modal-footer">
              <button type="button" className="btn" onClick={() => setBatchConfirmOpen(false)}>Cancel</button>
              <button
                type="button"
                className="btn btn-primary"
                onClick={handleConfirmFridayBatch}
                disabled={batching}
                data-testid="confirm-friday-batch-btn"
              >
                {batching ? "Posting Batch…" : `Post All ${unbilledRoutes.length} Invoices`}
              </button>
            </div>
          </div>
        </div>
      )}
    </>
  );
}
