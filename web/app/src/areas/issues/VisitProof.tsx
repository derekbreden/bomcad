import { useState } from "react";
import { createPortal } from "react-dom";
import { useQueries } from "@tanstack/react-query";
import { Camera, Printer, Share } from "lucide-react";
import { bomcadApi } from "../../api/client";
import { DrawerModal } from "../../components/DrawerModal";
import { arrayBufferToBase64, countOf, formatShortDate, triggerBlobDownload } from "../../lib/format";
import { useAppState } from "../../state/AppStateContext";
import { visitTime } from "./visitDates";
import type { Job } from "./work";
import "./VisitProof.css";

interface Attachment {
  meta: { mime_type: string; attachment_id: string; filename: string };
  content_base64: string;
}

async function readPhoto(tenant: string, id: string) {
  const { meta, content_base64 } = await bomcadApi.booksOp<Attachment>(tenant, "books.attachments.read", { attachment_id: id });
  if (!content_base64 || meta.attachment_id !== id) throw new Error("Photo unavailable");
  const original = new File([Uint8Array.from(atob(content_base64), c => c.charCodeAt(0))], meta.filename, { type: meta.mime_type });
  if (!/^image\/(jpeg|png|webp|avif|gif|heic|heif|bmp)$/i.test(original.type)) return { original };
  // Re-encode the pixels so the customer never receives the original filename, GPS tags or embedded thumbnails.
  const image = await createImageBitmap(original).catch(() => null);
  if (!image) return { original };
  try {
    const ratio = Math.min(1, 2048 / Math.max(image.width, image.height));
    const canvas = document.createElement("canvas");
    canvas.width = Math.max(1, Math.round(image.width * ratio));
    canvas.height = Math.max(1, Math.round(image.height * ratio));
    const context = canvas.getContext("2d");
    if (!context) return { original };
    context.fillStyle = "#fff";
    context.fillRect(0, 0, canvas.width, canvas.height);
    context.drawImage(image, 0, 0, canvas.width, canvas.height);
    const file = await new Promise<Blob | null>(resolve => canvas.toBlob(resolve, "image/jpeg", 0.92));
    if (!file) return { original };
    const src = "data:" + file.type + ";base64," + arrayBufferToBase64(await file.arrayBuffer());
    return { original, photo: { src, file } };
  } finally {
    image.close();
  }
}

export function VisitProof({ job }: { job: Job }) {
  const { activeTenant } = useAppState();
  const [open, setOpen] = useState(false);
  const { visit } = job;
  const count = visit.photos?.length ?? 0;
  if (!count && visit.status !== "completed") return null;
  const photos = count ? countOf(count, "photo") : "";
  return <>
    <button type="button" className="btn-link proof-open" onClick={() => setOpen(true)}>
      <Camera size={15} />{visit.status === "completed" ? ["Proof of service", photos].filter(Boolean).join(" · ") : "View " + photos}
    </button>
    {open && createPortal(<ProofDrawer key={JSON.stringify([activeTenant, visit.visit_id])} job={job} onClose={() => setOpen(false)} />, document.body)}
  </>;
}

function ProofDrawer({ job, onClose }: { job: Job; onClose: () => void }) {
  const { activeTenant, activeTenantObj, authUser } = useAppState();
  const { visit } = job;
  const photos = visit.photos ?? [];
  const complete = visit.status === "completed";
  const [selected, setSelected] = useState<string[]>([]);
  const [preview, setPreview] = useState(!photos.length);
  const [error, setError] = useState("");
  const results = useQueries({ queries: photos.map(photo => ({
    queryKey: ["visit-photo", activeTenant, authUser?.email, visit.visit_id, photo.attachment_id],
    queryFn: () => readPhoto(activeTenant, photo.attachment_id),
    gcTime: 0, staleTime: Infinity, retry: false,
  })) });
  const chosen = photos.flatMap(({ attachment_id, kind }, i) => {
    const image = results[i]?.data?.photo;
    return image && customerPhoto(kind) && selected.includes(attachment_id) ? [{ id: attachment_id, image }] : [];
  });
  const company = activeTenantObj?.legal_name;
  const date = formatShortDate(visit.visit_date, true);
  const time = visitTime(visit);
  const work = [
    "Job " + visit.visit_id,
    visit.appointment?.sales_line && "Order " + visit.appointment.sales_line.order_id,
    visit.billed_invoice_id && "Invoice " + visit.billed_invoice_id,
  ].filter(Boolean).join(" · ");
  const details = [
    visit.crew_id,
    time && "Scheduled for " + time,
    visit.duration_minutes > 0 && countOf(visit.duration_minutes, "minute") + " on site",
  ].filter(Boolean).join(" · ");
  const title = "Proof of service";
  const files = chosen.map(({ image }, i) => new File([image.file], "job-" + visit.visit_id + "-" + (i + 1) + ".jpg", { type: image.file.type }));
  const text = [company, title + " · " + date, job.customer, job.location, job.name, details, work].filter(Boolean).join("\n");
  const content = files.length ? { title, text, files } : { title, text };
  const canShare = !!navigator.share && (!files.length || navigator.canShare?.(content));
  const share = async () => {
    try { await navigator.share(content); }
    catch (err) {
      if (!(err instanceof Error && err.name === "AbortError")) setError("Couldn’t share this copy. Save it as a PDF instead.");
    }
  };
  const copy = <div className="proof-copy">
    <div className="proof-heading">
      <strong>{company}</strong>
      <h2>{title}</h2>
      <p>{work}</p>
    </div>
    <div className="proof-address">
      <strong>{job.customer}</strong>
      {job.location && <p>{job.location}</p>}
    </div>
    <div>
      <strong>{job.name}</strong>
      <p>Completed {date}</p>
      {details && <p>{details}</p>}
    </div>
    {chosen.map(({ id, image }, i) => <img className="proof-picture" key={id} src={image.src} alt={"Visit photo " + (i + 1)} />)}
  </div>;

  return <DrawerModal open onClose={onClose} variant={preview ? "modal" : "drawer"} title={preview ? "Customer copy" : "Visit photos"}
    subtitle={job.customer + " · " + date + " · Job " + visit.visit_id}
    footer={preview ? <>
      {!!photos.length && <button type="button" className="btn-link" aria-label="Choose photos" onClick={() => setPreview(false)}>Photos</button>}
      <button type="button" className="btn btn-primary" onClick={() => window.print()}><Printer size={15} />Print or save PDF</button>
      {canShare && <button type="button" className="btn" onClick={() => void share()}><Share size={15} />Share</button>}
    </> : complete ? <>
      <span>{chosen.length || "None"} selected</span>
      <button type="button" className="btn btn-primary" onClick={() => { setPreview(true); setError(""); }}>Preview customer copy</button>
    </> : <button type="button" className="btn" onClick={onClose}>Done</button>}>
    {preview ? <>
      {copy}
      {error && <p role="alert">{error}</p>}
    </> : <div className="work-detail">
      {photos.map(({ photo_id, attachment_id, kind }, i) => {
        const { data, isError, isPaused, refetch } = results[i];
        return <div className="work-form" key={photo_id}>
          {data ? <>
            {data.photo ? <img className="proof-picture" src={data.photo.src} alt={"Visit photo " + (i + 1)} />
              : <span>This file has no photo preview.</span>}
            <div className="work-row">
              {complete && data.photo && customerPhoto(kind) && <label className="proof-check">
                <input type="checkbox" checked={selected.includes(attachment_id)} onChange={event =>
                  setSelected(event.target.checked ? [...selected, attachment_id] : selected.filter(id => id !== attachment_id))} />
                Include photo {i + 1}
              </label>}
              {!customerPhoto(kind) && <span className="cell-muted">Private photo</span>}
              <button type="button" className="btn-link" onClick={() => triggerBlobDownload(data.original, data.original.name)}>Download original</button>
            </div>
          </> : isError || isPaused ? <p role="alert">Couldn’t load photo {i + 1}. <button type="button" className="btn-link" onClick={() => void refetch()}>Try again</button></p>
            : <span role="status">Loading photo {i + 1}…</span>}
        </div>;
      })}
    </div>}
    {createPortal(<article className="service-print proof-print">{complete && copy}</article>, document.body)}
  </DrawerModal>;
}

function customerPhoto(kind: string) {
  return ["before", "during", "after", "proof"].includes(kind);
}
