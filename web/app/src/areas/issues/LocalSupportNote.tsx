import { useState, type ChangeEvent, type FormEvent } from "react";
import { Plus } from "lucide-react";
import { PaperView } from "../../kept/PaperView";
import { OpenWorkFile, SavedWork } from "../../kept/SavedWork";
import { useKeptWork, useWorkDrop } from "../../kept/useKeptWork";
import { findRevision, latestRevision, newWork, reviseWork, sameFields, type KeptWork } from "../../kept/work";
import {
  blankFollowUp, followUpDecisions, followUpLimits as limits, followUps, followUpSheet, ticketAddress, ticketReference,
  type FollowUp,
} from "./followUpWork";
import "./localSupportNote.css";

type View = "start" | "edit" | "saved" | number;
type Note = KeptWork<FollowUp>;

function shownView(work: Note): View {
  const latest = latestRevision(work);
  if (latest && sameFields(latest.fields, work.draft)) return latest.revision;
  return sameFields(work.draft, blankFollowUp()) ? "start" : "edit";
}

const fileName = (work: Note, revision: number) =>
  [(work.draft.ticket.replace(/[^\p{L}\p{N}_-]+/gu, "-").replace(/^-+|-+$/g, "").slice(0, 65) || "Ticket") + " - follow-up",
    revision > 1 && "Rev " + revision].filter(Boolean).join(" - ");

function OriginalTicketLink({ url }: { url: string }) {
  if (!ticketAddress(url)) return null;
  return <a className="text-link" href={url} rel="noreferrer">Open original ticket <span aria-hidden="true">↗</span></a>;
}

export function LocalSupportNote() {
  const kept = useKeptWork([followUps], followUps, () => newWork(followUps, blankFollowUp()));
  const [chosen, setView] = useState<View>();
  const [ticketLink, setTicketLink] = useState("");
  const [issue, setIssue] = useState("");
  const work = kept.opened?.work;
  const view = chosen ?? (kept.opened && (kept.opened.shown ?? shownView(kept.opened.work)));

  const open = async (input: File | string) => {
    setIssue("");
    const result = await kept.open(input).catch(() => undefined);
    if (!result) {
      setIssue("Choose the PDF of a follow-up note saved here.");
      return;
    }
    setView(result.shown ?? shownView(result.work));
  };
  const holding = useWorkDrop(input => void open(input));

  if (!work) return <p className="tool-opening" role="status">Opening the follow-up note…</p>;
  const fields = work.draft;
  const write = (draft: FollowUp) => void kept.keep({ ...work, draft, updatedAt: new Date().toISOString() }, work);
  const bind = (field: keyof FollowUp) => ({
    name: field,
    value: fields[field],
    onChange: (event: ChangeEvent<HTMLInputElement | HTMLSelectElement | HTMLTextAreaElement>) => {
      setIssue("");
      write({ ...fields, [field]: event.currentTarget.value });
    },
  });
  const show = (next: Note) => {
    setIssue("");
    kept.show(next);
    setView(shownView(next));
  };
  const beginNote = (draft = blankFollowUp()) => {
    const note = newWork(followUps, draft);
    setIssue("");
    setTicketLink("");
    if (sameFields(draft, blankFollowUp())) kept.show(note);
    else void kept.keep(note);
    setView(sameFields(draft, blankFollowUp()) ? "start" : "edit");
  };
  const startFromLink = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const original = ticketAddress(ticketLink.trim());
    if (!original || original.length > limits.original) {
      setIssue("Enter a full http:// or https:// ticket link.");
      return;
    }
    const draft = { ...blankFollowUp(), original, ticket: ticketReference(original) };
    if (sameFields(fields, blankFollowUp())) {
      write(draft);
      setView("edit");
    } else beginNote(draft);
  };
  const save = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    try {
      const revised = reviseWork(followUps, work);
      void kept.keep(revised, work);
      setView(latestRevision(revised)!.revision);
    } catch (err) {
      setIssue(err instanceof Error ? err.message : "Check the note.");
    }
  };
  const revision = typeof view === "number" ? findRevision(work, view) : undefined;

  return <section className={"local-support-note" + (holding ? " kept-holding" : "")} aria-labelledby="local-support-note-heading">
    <h2 id="local-support-note-heading">{view === "start" ? "Start with your ticket link" : "Follow-up note"}</h2>
    <p>Keep the note on this device, print it or take it back to your tracker.</p>
    <div className="kept-toolbar">
      {view === "saved"
        ? <button type="button" className="btn" onClick={() => setView(shownView(work))}>Back to current note</button>
        : <button type="button" className="btn btn-ghost" onClick={() => setView("saved")}>Saved notes</button>}
      {view !== "start" && <button type="button" className="btn" onClick={() => beginNote()}><Plus size={15} /> New note</button>}
      <OpenWorkFile label="Open PDF" onOpen={file => void open(file)} />
    </div>
    {kept.unkept && <p className="kept-status" role="status">This note couldn’t be kept on this device. Save it to download its PDF.</p>}
    {kept.unread && <p className="kept-issue" role="alert">This link couldn’t be opened. Ask for the PDF or a new link.</p>}
    {issue && <p className="local-support-error" role="alert">{issue}</p>}
    {view === "saved" ? <SavedWork kind={followUps} onOpen={show}
      detail={note => note.reply.split("\n")[0].slice(0, 80)}
      state={note => shownView(note) === "edit" || shownView(note) === "start" ? "Draft" : note.draft.decision} />
    : view === "start" ? <form onSubmit={startFromLink}>
      <label>Ticket link <input className="input" type="url" inputMode="url" required
        maxLength={limits.original} placeholder="https://…" value={ticketLink} onChange={event => {
          setTicketLink(event.currentTarget.value);
          setIssue("");
        }} /></label>
      <div className="local-support-actions">
        <button className="button" type="submit">Write the follow-up</button>
        <button className="btn-link" type="button" onClick={() => setView("edit")}>Start without a link</button>
      </div>
    </form>
    : revision ? <PaperView kind={followUps} work={work} revision={revision} sheetOf={followUpSheet}
      filename={fileName(work, revision.revision)}
      editLabel={revision.revision === latestRevision(work)?.revision && shownView(work) !== "edit" ? "Revise note" : "Back to draft"}
      onEdit={() => setView("edit")} onSelectRevision={setView} />
    : <form onSubmit={save}>
      <label>Ticket reference <input className="input" {...bind("ticket")} maxLength={limits.ticket} required /></label>
      <label>Original ticket link <input className="input" {...bind("original")} type="url" inputMode="url" maxLength={limits.original} placeholder="Optional" /></label>
      <label>Previous check <textarea className="textarea" {...bind("previous")} rows={2} maxLength={limits.previous} placeholder="Optional" /></label>
      <label>New customer reply <textarea className="textarea" {...bind("reply")} rows={3} maxLength={limits.reply} required /></label>
      <div className="local-support-decision">
        <label>Decision <select className="select" {...bind("decision")} required>
          <option value="">Choose a decision</option>
          {followUpDecisions.map(decision => <option key={decision}>{decision}</option>)}
        </select></label>
        <label>Next step <textarea className="textarea" {...bind("next")} rows={4} maxLength={limits.next} placeholder="Optional" /></label>
      </div>
      <div className="local-support-actions">
        <button className="button" type="submit">Save note</button>
        {latestRevision(work) && <button type="button" className="btn btn-ghost" onClick={() => setView(latestRevision(work)!.revision)}>
          Last saved note
        </button>}
        <OriginalTicketLink url={fields.original} />
      </div>
    </form>}
  </section>;
}
