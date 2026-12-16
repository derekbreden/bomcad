import { useState, type FormEvent } from "react";
import { Camera, Plus, RefreshCw, Trash2, Truck } from "lucide-react";
import { useOpenRecord } from "../../../components/RecordLink";
import type { DemoRecurringRoute } from "../../../data/demoWorkspace";
import { countOf, fileToBase64, formatMoney, parseDecimal, todayIsoDate } from "../../../lib/format";
import { captureReceiptNative, hasNativeReceiptCamera } from "../../../lib/nativeBridge";
import type { OfflineAttachmentKind, OfflinePhotoAttachment } from "../../../offline/queue";
import type { OfflineSyncState } from "../../../offline/useOfflineSync";
import { useAppState, useCapabilities } from "../../../state/AppStateContext";
import type { VisitAddOnLine, VisitStatus } from "../../../types/domain";
import { visitTime } from "../../issues/visitDates";
import { jobStatus, visitWhen, type Job } from "../../issues/work";
import { VisitProof } from "../../issues/VisitProof";
import type { LiveServiceCustomer, LiveServiceRouteRaw } from "./ServiceCrmPanel";
import "../../issues/work.css";

interface RouteChoice {
  id: string;
  name: string;
  location: string;
  crew?: string;
  source?: LiveServiceRouteRaw;
}

interface Props {
  customers: LiveServiceCustomer[];
  routes: LiveServiceRouteRaw[];
  preview: DemoRecurringRoute[];
  jobs: Job[];
  focus: string;
  offlineSync: OfflineSyncState;
  onRoutes: () => void;
}

function matchesService(job: Job, route: LiveServiceRouteRaw) {
  const normalize = (name: string) => name.trim().replace(/\s+/g, " ").toLowerCase();
  return job.visit.customer_id === route.customer_id && job.visit.property_id === route.property_id &&
    (job.visit.route_id === route.route_id || normalize(job.name) === normalize(route.name));
}

export function ServiceFieldVisits({ customers, routes, preview, jobs, focus, offlineSync, onRoutes }: Props) {
  const { liveAuthenticated, navigate } = useAppState();
  const caps = useCapabilities();
  const [day, setDay] = useState("");
  const [choice, setChoice] = useState(focus ? "job:" + focus : "");
  const booked = jobs.filter(({ visit }) => visit.status === "scheduled" || visit.status === "completed");
  const focused = booked.find(j => j.visit.visit_id === focus);
  const date = day || focused?.visit.visit_date || todayIsoDate();
  const stops = booked.filter(j => j.visit.visit_date === date);
  const options: RouteChoice[] = routes.length || liveAuthenticated ? routes.map(route => {
    const customer = customers.find(c => c.customer_id === route.customer_id);
    return {
      id: route.route_id, name: [customer?.name, route.name].filter(Boolean).join(" · "),
      location: customer?.properties.find(p => p.property_id === route.property_id)?.label ?? "",
      crew: route.assigned_crew_id, source: route,
    };
  }) : preview.map(r => ({ id: r.routeId, name: r.customer, location: r.propertyAddress, crew: r.crewId }));
  const selected = choice || (stops.length === 1 ? "job:" + stops[0].visit.visit_id : !stops.length ? options[0]?.id ?? "" : "");
  const job = stops.find(j => "job:" + j.visit.visit_id === selected);
  const route = !job ? options.find(r => r.id === selected) : undefined;
  const recurring = route?.source;
  const existing = recurring && stops.filter(j => matchesService(j, recurring));
  const pick = (stop: Job) => { setDay(stop.visit.visit_date); setChoice("job:" + stop.visit.visit_id); };
  const openRecord = useOpenRecord();

  if (caps.is_agent || !caps.can_post_journal) return <p>Your role can review visits in Jobs.</p>;

  return <div className="grid-2" style={{ alignItems: "start" }}>
    <section className="card">
      <header className="card-header work-row">
        <h2 className="card-title"><Truck size={14} />{job ? "Crew details" : "Log Field Service Visit"}</h2>
        {!offlineSync.isOnline && <span className="status-signal warn">Offline · Saved on this device</span>}
      </header>
      <div className="card-body work-form">
        <label className="field" htmlFor="visit-date">Visit date
          <input type="date" id="visit-date" className="input" value={date} onChange={event => {
            setDay(event.target.value); setChoice("");
          }} />
        </label>
        {focus && !focused && !day && <p role="alert">That visit is no longer available. Choose a visit from the list.</p>}
        {stops.length || options.length ? <label className="field" htmlFor="visit-route">Visit or route
          <select className="select" style={{ maxWidth: "100%" }} id="visit-route" value={selected ?? ""}
            onChange={event => setChoice(event.target.value)}>
            <option value="" disabled>Choose a visit</option>
            {!!stops.length && <optgroup label="Booked and recorded visits">
              {stops.map(j => <option key={j.visit.visit_id} value={"job:" + j.visit.visit_id}>
                {[visitTime(j.visit), j.customer, stops.length > 1 ? j.name : null, stops.length > 1 ? j.location : null].filter(Boolean).join(" · ")}
              </option>)}
            </optgroup>}
            {!!options.length && <optgroup label="New visit on a recurring route">
              {options.map(r => <option key={r.id} value={r.id}>{[r.name, r.location].filter(Boolean).join(" · ")}</option>)}
            </optgroup>}
          </select>
        </label> : <div className="work-form">
          <p>No visits on this date.</p>
          <div className="work-row">
            <button type="button" className="btn" onClick={() => navigate("work.jobs")}>Open jobs</button>
            <button type="button" className="btn-link" onClick={onRoutes}>Set up a recurring route</button>
          </div>
        </div>}
        {!!existing?.length ? <div className="work-form">
          <strong>{existing.length === 1 ? "There’s already a visit for this service." : "Which stop did the crew visit?"}</strong>
          {existing.map(j => <button key={j.visit.visit_id} type="button" className="work-related" onClick={() => pick(j)}>
            <span><small>{visitWhen(j.visit)} · {jobStatus(j)}</small>{j.customer} · {j.name}</span>Add details
          </button>)}
          <button type="button" className="btn-link" onClick={() => navigate("work.jobs")}>Schedule a separate visit in Jobs</button>
        </div> : (job || route) && <VisitForm key={date + selected} date={date} job={job} route={route} offlineSync={offlineSync} />}
        {job && <button type="button" className="work-related" onClick={() => openRecord("service_visit", job.visit.visit_id)}>
          <span>Open job {job.visit.visit_id}<small>{job.customer} · {visitWhen(job.visit)}</small></span>→
        </button>}
      </div>
    </section>
    <div className="work-form">
      {!!offlineSync.queued.length && <section className="card">
        <header className="card-header work-row">
          <h2 className="card-title">{countOf(offlineSync.queued.length, "change")} waiting to sync</h2>
          <button type="button" className="btn" disabled={!offlineSync.isOnline || offlineSync.isFlushing}
            onClick={() => void offlineSync.flushNow()}><RefreshCw size={12} />Sync now</button>
        </header>
        {offlineSync.queued.map(item => <article key={item.id} className="work-row work-note">
          <div><strong>{item.label}</strong>
            {!!item.payload.notes && <p>{String(item.payload.notes)}</p>}
            {item.attachment && <small>{item.attachment.filename}</small>}
            {item.lastError && <p role="alert">{item.lastError}</p>}
          </div>
          <button type="button" className="btn btn-icon btn-ghost" aria-label="Remove queued item"
            onClick={() => void offlineSync.discardQueued(item.id)}><Trash2 size={14} /></button>
        </article>)}
      </section>}
      {liveAuthenticated && <section className="card">
        <div className="card-header work-row">
          <h2 className="card-title">Booked and completed visits</h2>
          <button type="button" className="btn-link" onClick={() => navigate("work.jobs")}>Open jobs</button>
        </div>
        <VisitList jobs={booked} selected={job?.visit.visit_id} pick={pick} />
      </section>}
    </div>
  </div>;
}

function VisitList({ jobs, selected, pick }: { jobs: Job[]; selected?: string; pick: (job: Job) => void }) {
  const [text, setText] = useState("");
  const today = todayIsoDate();
  const shown = jobs.filter(job => [job.customer, job.location, job.name, job.visit.crew_id, visitWhen(job.visit), job.visit.visit_date]
    .join(" ").toLowerCase().includes(text.trim().toLowerCase())).sort((a, b) => {
      const x = a.visit.visit_date, y = b.visit.visit_date;
      return x > today && y > today ? x.localeCompare(y) : (x > today) !== (y > today) ? (x > today ? 1 : -1) : y.localeCompare(x);
    });
  return <div className="work-queue">
    {jobs.length > 0 && <div className="work-search"><input type="search" placeholder="Search visits by customer, date or crew"
      aria-label="Search visits" value={text} onChange={event => setText(event.target.value)} /></div>}
    {!shown.length && <p className="cell-muted">{jobs.length ? "No matching visits." : "No bookings yet."}</p>}
    <div style={{ maxHeight: "50vh", overflowY: "auto" }}>
      {shown.map(job => <button className="work-entry work-row" style={{ width: "100%" }} type="button" key={job.visit.visit_id}
        aria-current={selected === job.visit.visit_id || undefined} onClick={event => {
          pick(job);
          if (window.innerWidth < 760) event.currentTarget.closest(".grid-2")?.scrollIntoView();
        }}>
        <span><small>{visitWhen(job.visit)} · {jobStatus(job)}</small><strong>{job.customer}</strong>
          <small>{[job.name, job.location, job.visit.crew_id].filter(Boolean).join(" · ")}</small></span>
      </button>)}
    </div>
  </div>;
}

function VisitForm({ date, job, route, offlineSync }: {
  date: string; job?: Job; route?: RouteChoice; offlineSync: OfflineSyncState;
}) {
  const { activeTenant, pushToast, reportApiError } = useAppState();
  const visit = job?.visit;
  const future = !visit && date > todayIsoDate();
  const [outcome, setOutcome] = useState<VisitStatus | "">(future ? "" : "completed");
  const [crew, setCrew] = useState(visit?.crew_id ?? route?.crew ?? "");
  const [minutes, setMinutes] = useState(visit?.duration_minutes ? String(visit.duration_minutes) : "");
  const [miles, setMiles] = useState(visit?.mileage && parseDecimal(visit.mileage) ? visit.mileage : "");
  const [notes, setNotes] = useState("");
  const [extras, setExtras] = useState<VisitAddOnLine[]>([]);
  const [photo, setPhoto] = useState<OfflinePhotoAttachment>();
  const [kind, setKind] = useState<OfflineAttachmentKind>(job ? "visit_proof" : "receipt");
  const [product, setProduct] = useState("");
  const [registration, setRegistration] = useState("");
  const [rate, setRate] = useState("");
  const [busy, setBusy] = useState(false);

  const update = (index: number, change: Partial<VisitAddOnLine>) =>
    setExtras(prev => prev.map((line, i) => i === index ? { ...line, ...change } : line));
  const photoFrom = async (file?: File) => {
    if (!file) return;
    try {
      setPhoto({ filename: file.name, mimeType: file.type || "image/jpeg", sizeBytes: file.size, contentBase64: await fileToBase64(file) });
    } catch (err) { reportApiError("Attach photo", err); }
  };
  const takePhoto = async () => {
    try {
      const capture = await captureReceiptNative({ source: "camera" });
      if (capture) setPhoto({ filename: capture.filename, mimeType: capture.mimeType || "image/jpeg", sizeBytes: capture.byteLength, contentBase64: capture.base64 });
    } catch (err) { reportApiError("Take photo", err); }
  };
  const changedTime = Number(minutes) !== (visit?.duration_minutes ?? 0);
  const changedMiles = Number(miles) !== parseDecimal(visit?.mileage ?? "0");
  const changedCrew = crew.trim() !== (visit?.crew_id ?? "");
  const hasEntry = !!(notes.trim() || extras.length || photo || product.trim() || registration.trim() || rate.trim() || changedTime || changedMiles || changedCrew);
  const save = async (event: FormEvent) => {
    event.preventDefault();
    const routeId = visit?.route_id ?? route?.id;
    const status = visit?.status === "scheduled" ? "scheduled" : visit ? "completed" : outcome;
    if (busy || !routeId || !date || (visit && !hasEntry) || !status || (future && status === "completed")) return;
    setBusy(true);
    try {
      const chemical = [product, registration, rate].map(s => s.trim()).filter(Boolean).join(" · ");
      const res = await offlineSync.recordServiceVisit({
        tenant: activeTenant, routeId, propertyName: job ? [job.customer, job.name].join(" · ") : route!.name,
        existingVisitId: visit?.visit_id, visitDate: date,
        status,
        addOnLines: extras, notes: [notes.trim(), chemical].filter(Boolean).join("\n"),
        crewId: !visit || changedCrew ? crew.trim() : undefined,
        durationMinutes: changedTime ? Number(minutes) : undefined,
        mileage: changedMiles ? miles.trim() || "0" : undefined,
        attachment: photo, attachmentKind: photo ? kind : undefined,
      });
      if (res.mode === "failed") {
        pushToast({ tone: "warn", title: "Couldn’t save this visit", detail: "Review the change waiting to sync." });
        return;
      }
      setPhoto(undefined); setExtras([]); setNotes(""); setProduct(""); setRegistration(""); setRate("");
      if (!visit) { setMinutes(""); setMiles(""); }
      pushToast(res.mode === "online"
        ? { tone: "ok", title: visit ? "Crew details saved" : outcome === "completed" ? "Visit ready to bill" : "Skipped visit recorded" }
        : { tone: "warn", title: "Saved on this device", detail: "Waiting to sync with your company." });
    } catch (err) { reportApiError("Save visit", err); } finally { setBusy(false); }
  };

  return <form className="work-form" onSubmit={event => void save(event)}>
    {job && visit ? <div className="work-note work-form">
      <div className="work-row"><strong>{job.customer}</strong><strong className="num">{formatMoney(job.total, job.currency)}</strong></div>
      <span>{job.name}{job.location && ` · ${job.location}`}</span>
      <small>{visitWhen(visit)} · {visit.billed_invoice_id ? "Invoice " + visit.billed_invoice_id : jobStatus(job)}</small>
      {visit.notes && <div style={{ whiteSpace: "pre-wrap" }}>{visit.notes}</div>}
      <VisitProof job={job} />
    </div> : <label className="field" htmlFor="visit-status">Visit outcome
      <select className="select" id="visit-status" required value={outcome} onChange={event => setOutcome(event.target.value as VisitStatus)}>
        {future ? <option value="" disabled>Choose a reason to skip</option>
          : <option value="completed">Completed · ready to bill</option>}
        <option value="skipped_rain">Skipped · weather</option>
        <option value="skipped_locked_gate">Skipped · no access</option>
      </select>
    </label>}
    <label className="field" htmlFor="visit-notes">{visit ? "Add a private crew note" : "Property Notes & Add-On Details"}
      <textarea className="textarea" id="visit-notes" rows={3} value={notes} onChange={event => setNotes(event.target.value)} />
    </label>
    <div className="form-grid" style={{ gridTemplateColumns: "minmax(0, 1.4fr) repeat(2, minmax(0, 1fr))" }}>
      <label className="field">Crew<input className="input" required={!!visit?.crew_id} id="visit-crew" value={crew} onChange={event => setCrew(event.target.value)} /></label>
      <label className="field">Minutes<input type="number" min={0} className="input num" id="visit-mins" value={minutes} onChange={event => setMinutes(event.target.value)} /></label>
      <label className="field">Mileage<input className="input num" inputMode="decimal" pattern="[0-9]*[.]?[0-9]+" value={miles} onChange={event => setMiles(event.target.value)} /></label>
    </div>
    {!visit?.billed_invoice_id && !visit?.appointment?.sales_line && !visit?.appointment?.return_visit && <div className="work-form">
      <div className="work-row">
        <strong>{extras.length ? countOf(extras.length, "extra charge") : "Extra work"}</strong>
        <button className="btn" type="button" onClick={() => setExtras(old => [...old, { description: "", quantity: "1", unit_price: "", taxable: true }])}><Plus size={13} />Add Charge</button>
      </div>
      {extras.map((line, index) => <div className="form-grid" key={index}>
        <label className="field">Description<input className="input" required aria-label="Add-on description" value={line.description} onChange={event => update(index, { description: event.target.value })} /></label>
        <label className="field">Quantity<input className="input" required aria-label="Add-on qty" type="number" min="0.001" step="any" value={line.quantity} onChange={event => update(index, { quantity: event.target.value })} /></label>
        <label className="field">Unit price<input className="input" required aria-label="Add-on unit price" type="number" min="0" step="any" value={line.unit_price} onChange={event => update(index, { unit_price: event.target.value })} /></label>
        <div className="work-row"><label><input type="checkbox" checked={line.taxable} onChange={event => update(index, { taxable: event.target.checked })} /> Taxable</label>
          <button className="btn btn-icon" type="button" aria-label="Remove add-on" onClick={() => setExtras(old => old.filter((_, i) => i !== index))}><Trash2 size={14} /></button>
        </div>
      </div>)}
    </div>}
    <details>
      <summary>Product application notes</summary>
      <div className="form-grid">
        <label className="field">Product<input id="visit-epa-prod" className="input" value={product} onChange={event => setProduct(event.target.value)} /></label>
        <label className="field">Registration number<input id="visit-epa-reg" className="input" value={registration} onChange={event => setRegistration(event.target.value)} /></label>
        <label className="field">Application rate<input className="input" value={rate} onChange={event => setRate(event.target.value)} /></label>
      </div>
    </details>
    <label className="field">Save attachment as
      <select className="select" value={kind} onChange={event => {
        if (photo?.mimeType === "application/pdf") setPhoto(undefined);
        setKind(event.target.value as OfflineAttachmentKind);
      }}>
        <option value="visit_proof">Proof of service</option>
        <option value="private_photo">Private visit photo</option>
        <option value="receipt">Expense receipt</option>
      </select>
    </label>
    <div className="work-row">
      <label className="btn"><Camera size={14} />{photo ? photo.filename : kind === "receipt" ? "Add expense receipt" : "Add photo"}
        <input type="file" accept={kind === "receipt" ? "image/*,application/pdf" : "image/*"} hidden onChange={event => { void photoFrom(event.target.files?.[0]); event.target.value = ""; }} />
      </label>
      {hasNativeReceiptCamera() && <button type="button" className="btn" onClick={() => void takePhoto()}>Take photo</button>}
      <button type="submit" className="btn btn-primary" disabled={busy || (visit ? !hasEntry : !outcome)}>
        {busy ? "Saving…" : !offlineSync.isOnline ? "Queue Visit Offline" : visit ? "Save crew details" : "Record Visit"}
      </button>
    </div>
  </form>;
}
