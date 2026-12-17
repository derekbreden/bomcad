import { useEffect, useLayoutEffect, useRef, useState, type ChangeEvent, type FormEvent } from "react";
import { triggerBlobDownload } from "../../lib/format";
import "./localSupportNote.css";

const prefix = "bomcad:support-follow-up:";
const decisions = ["Reopen", "Keep closed", "Check further"];
const blank = { ticket: "", original: "", previous: "", reply: "", decision: "", next: "" };
const limits = { ticket: 80, original: 500, previous: 2000, reply: 3000, decision: 20, next: 500 };
type Note = typeof blank;
type Field = keyof Note;
type SavedNote = { key: string; note: Note };

function originalTicketUrl(value: string) {
  try {
    const url = new URL(value);
    return ["https:", "http:"].includes(url.protocol) && !url.username && !url.password ? url.href : "";
  } catch {
    return "";
  }
}

function noteKey(note: Note) {
  return prefix + JSON.stringify([note.ticket.normalize("NFKC").toUpperCase(), note.original]);
}

function readNote(key: string): SavedNote | undefined {
  try {
    const value: unknown = JSON.parse(localStorage.getItem(key) ?? "null");
    if (!value || typeof value !== "object") return;
    const note = value as Note;
    const fields = Object.keys(blank) as Field[];
    if (fields.some(field => typeof note[field] !== "string" || note[field].length > limits[field])) return;
    if (!note.ticket.trim() || !note.reply.trim() || !decisions.includes(note.decision) ||
      note.original && originalTicketUrl(note.original) !== note.original || noteKey(note) !== key) return;
    return {key, note};
  } catch {
    return undefined;
  }
}

function readSavedNotes() {
  const notes: SavedNote[] = [];
  try {
    for (let index = 0; index < localStorage.length; index++) {
      const key = localStorage.key(index);
      if (!key?.startsWith(prefix)) continue;
      const saved = readNote(key);
      if (saved) notes.push(saved);
    }
  } catch {
    // A new note can still be downloaded.
  }
  return notes.sort((a, b) => a.note.ticket.localeCompare(b.note.ticket) ||
    a.note.original.localeCompare(b.note.original));
}

function downloadNote(note: Note) {
  const sections = [
    note.ticket + " follow-up",
    note.original && "Original ticket\n" + note.original,
    note.previous && "Previous check\n" + note.previous,
    "New customer reply\n" + note.reply,
    "Decision\n" + note.decision,
    note.next && "Next step\n" + note.next,
  ];
  const name = note.ticket.replace(/[^\p{L}\p{N}_-]+/gu, "-").replace(/^-+|-+$/g, "").slice(0, 65) || "Ticket";
  const filename = name + " - follow-up.txt";
  triggerBlobDownload(new Blob([sections.filter(Boolean).join("\n\n") + "\n"], {type: "text/plain;charset=utf-8"}), filename);
  return filename;
}

export function LocalSupportNote() {
  const [draft, setDraft] = useState(blank);
  const [notes, setNotes] = useState(readSavedNotes);
  const [selected, setSelected] = useState("");
  const [error, setError] = useState("");
  const [result, setResult] = useState<{ note: Note; status: string; focus: boolean }>();
  const savedCard = useRef<HTMLElement>(null);

  useEffect(() => {
    const update = (event: StorageEvent) => {
      if (event.key === null || event.key.startsWith(prefix)) setNotes(readSavedNotes());
    };
    window.addEventListener("storage", update);
    return () => window.removeEventListener("storage", update);
  }, []);

  useLayoutEffect(() => {
    if (!result?.focus) return;
    savedCard.current?.focus({preventScroll: true});
    savedCard.current?.scrollIntoView({block: "nearest"});
  }, [result]);

  const bind = (field: Field) => ({
    name: field,
    value: draft[field],
    onChange: (event: ChangeEvent<HTMLInputElement | HTMLSelectElement | HTMLTextAreaElement>) => {
      const value = event.currentTarget.value;
      setDraft(current => ({...current, [field]: value}));
      setError("");
      setResult(undefined);
    },
  });

  function chooseSaved(key: string) {
    const saved = key ? readNote(key) : undefined;
    setSelected(saved?.key ?? "");
    setDraft(saved?.note ?? blank);
    setError("");
    setResult(saved ? {note: saved.note, status: "Saved on this device.", focus: false} : undefined);
  }

  function save(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const note: Note = {
      ticket: draft.ticket.trim(), original: originalTicketUrl(draft.original.trim()),
      previous: draft.previous.trim(), reply: draft.reply.trim(), decision: draft.decision, next: draft.next.trim(),
    };
    if (draft.original.trim() && (!note.original || note.original.length > limits.original)) {
      setError("Enter a full http:// or https:// ticket link.");
      return;
    }
    if (!note.ticket || !note.reply || !decisions.includes(note.decision)) {
      setError("Enter the ticket reference, the customer reply and a decision.");
      return;
    }
    try {
      const key = noteKey(note);
      localStorage.setItem(key, JSON.stringify(note));
      setSelected(key);
      setNotes(readSavedNotes());
      setResult({note, status: "Saved on this device.", focus: true});
    } catch {
      setResult({note, status: "Download the text note to keep this update.", focus: true});
    }
    setError("");
  }

  return <section className="local-support-note" aria-labelledby="local-support-note-heading">
    <h2 id="local-support-note-heading">Follow-up note</h2>
    <p>Keep a note on this device or take a text copy back to the original ticket.</p>
    {notes.length > 0 && <label className="local-support-saved">
      Saved notes
      <select className="select" value={selected} onChange={event => chooseSaved(event.currentTarget.value)}>
        <option value="">New note</option>
        {notes.map(({key, note}) => <option key={key} value={key}>
          {note.ticket}{note.original && " · " + note.original}
        </option>)}
      </select>
    </label>}
    <form onSubmit={save}>
      <label>Ticket reference <input className="input" {...bind("ticket")} maxLength={limits.ticket} required /></label>
      <label>Original ticket link <input className="input" {...bind("original")} type="url" inputMode="url" maxLength={limits.original} placeholder="Optional" /></label>
      <label>Previous check <textarea className="textarea" {...bind("previous")} rows={2} maxLength={limits.previous} placeholder="Optional" /></label>
      <label>New customer reply <textarea className="textarea" {...bind("reply")} rows={3} maxLength={limits.reply} required /></label>
      <div className="local-support-decision">
        <label>Decision <select className="select" {...bind("decision")} required>
          <option value="">Choose a decision</option>
          {decisions.map(decision => <option key={decision}>{decision}</option>)}
        </select></label>
        <label>Next step <input className="input" {...bind("next")} maxLength={limits.next} placeholder="Optional" /></label>
      </div>
      {error && <p className="local-support-error" role="alert">{error}</p>}
      <div className="local-support-actions">
        <button className="button" type="submit">Save note on this device</button>
      </div>
    </form>
    {result && <section className="local-support-result" ref={savedCard} tabIndex={-1} aria-label="Saved follow-up">
      <h3>{result.note.ticket} follow-up</h3>
      <p role="status">{result.status}</p>
      <div className="local-support-actions">
        <button className="btn" type="button" onClick={() => setResult({
          note: result.note, status: "Downloaded " + downloadNote(result.note), focus: false,
        })}>Download text note</button>
        {result.note.original && <a className="text-link" href={result.note.original} rel="noreferrer">
          Open original ticket <span aria-hidden="true">↗</span>
        </a>}
      </div>
    </section>}
  </section>;
}
