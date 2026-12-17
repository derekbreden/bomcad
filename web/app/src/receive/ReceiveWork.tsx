import { Suspense, useEffect, useRef, useState } from "react";
import { FileUp } from "lucide-react";
import { workFileTypes, readWorkChoices } from "../kept/open";
import { forgetWork, keepWork, keptWorkOf } from "../kept/store";
import { useWorkDrop } from "../kept/useKeptWork";
import { readWork, type KeptWork, type WorkKind } from "../kept/work";
import { arenaOf, finishArrivingWork, requestArrivingWork } from "../kept/workspace";
import { useAppState } from "../state/AppStateContext";
import { useCompany } from "../state/useCompany";
import { FrameContext, ReceiveFrame, withArticle } from "./frame";
import { onReceiverOpened } from "./opening";
import { arrivingKinds, receivers } from "./receivers";
import "./receive.css";

interface Arrived {
  work: KeptWork<unknown>;
  kind: WorkKind<unknown>;
  files: File[];
}

const unreadable = "Choose the PDF or file you saved from a Bomcad tool, or paste the link to it.";

function kindOf(work: KeptWork<unknown>) {
  return arrivingKinds.find(kind => kind.name === work.kind)!;
}

function WorkDrop({ onDrop }: { onDrop: (input: File | string) => void }) {
  useWorkDrop(onDrop);
  return null;
}

/** Work whose kind no receiver takes in yet: shown, kept on this computer, and offered again here. */
function Held({ arrived }: { arrived: Arrived }) {
  const { work, kind } = arrived;
  const arena = arenaOf(kind);
  useEffect(() => { void keepWork(work); }, [work]);
  return <ReceiveFrame>
    <section className="receive-held" aria-label={kind.noun}>
      <h3>{kind.title(work.draft)}</h3>
      <p className="cell-muted">{kind.noun[0].toUpperCase() + kind.noun.slice(1)} · {work.id}</p>
      <p>It goes to {arena.label} in {arena.studio}, which can’t take {withArticle(kind.noun)} in yet.
        It stays on this computer until it can, here under Bring in your work.</p>
    </section>
  </ReceiveFrame>;
}

/** Nothing has arrived: choose a file, paste a link, or pick up work kept here earlier. */
function Choose({ message, packet, onLink, onOpen }: {
  message: string;
  packet?: KeptWork<unknown>[];
  onLink: (link: string) => void;
  onOpen: (arrived: Arrived) => void;
}) {
  const [link, setLink] = useState("");
  const [kept, setKept] = useState<KeptWork<unknown>[]>([]);
  useEffect(() => {
    if (packet) return;
    let live = true;
    void Promise.all(arrivingKinds.map(kind => keptWorkOf(kind))).then(lists => {
      if (live) setKept(lists.flat().sort((a, b) => b.updatedAt.localeCompare(a.updatedAt)));
    });
    return () => { live = false; };
  }, [packet]);
  const choices = packet ?? kept;
  return <ReceiveFrame>
    {message ? <p role="alert">{message}</p> : !packet && <p>{unreadable}</p>}
    {!packet &&
    <form className="receive-link" onSubmit={event => {
      event.preventDefault();
      if (link.trim()) onLink(link);
    }}>
      <label>Link<input className="input" type="url" inputMode="url" value={link} placeholder="https://bomcad.com/…"
        onChange={event => setLink(event.target.value)} /></label>
      <button type="submit" className="btn" disabled={!link.trim()}>Open link</button>
    </form>}
    {choices.length > 0 && <section className="receive-kept" aria-labelledby="receive-kept-heading">
      <h3 id="receive-kept-heading">{packet ? "Choose one job from the PDF" : "Kept on this computer"}</h3>
      <ul>{choices.map(work => {
        const kind = kindOf(work);
        return <li key={work.id + "/" + work.revisions.length}>
          <button type="button" className="btn-link" onClick={() => onOpen({ work, kind, files: [] })}>{kind.title(work.draft)}</button>
          <span className="cell-muted">{packet ? work.id + " · Rev " + work.revisions.length : kind.noun + " · " + arenaOf(kind).label}</span>
        </li>;
      })}</ul>
    </section>}
  </ReceiveFrame>;
}

/**
 * The one place a workspace receives kept work, however it comes: handed over by the tool's tab,
 * or as a PDF, a kept file or a link the person chooses, drops or pastes. It shows what arrived
 * and lets the kind's receiver bring it in as the matching record.
 */
export function ReceiveWork() {
  const { activeTenant } = useAppState();
  const company = useCompany();
  const [open, setOpen] = useState(false);
  const [arrived, setArrived] = useState<Arrived>();
  const [packet, setPacket] = useState<KeptWork<unknown>[]>();
  const [message, setMessage] = useState("");
  const reading = useRef(0);
  const picker = useRef<HTMLInputElement>(null);

  const take = (work: KeptWork<unknown> | undefined, files: File[] = []) => {
    if (!work) {
      setMessage(unreadable);
      return;
    }
    setMessage("");
    setArrived({ work, kind: kindOf(work), files });
  };

  useEffect(() => requestArrivingWork(activeTenant, arrival => {
    let work: KeptWork<unknown> | undefined;
    try {
      work = readWork(JSON.parse(arrival.work), arrivingKinds);
    } catch {
      work = undefined;
    }
    take(work, arrival.files);
    setOpen(true);
  }, text => {
    setMessage(text);
    setOpen(true);
  }), [activeTenant]);

  useEffect(() => onReceiverOpened(() => {
    reading.current++;
    setPacket(undefined);
    setArrived(undefined);
    setMessage("");
    setOpen(true);
  }), []);

  const read = (input: File | string) => {
    const sequence = ++reading.current;
    setMessage("");
    setArrived(undefined);
    setPacket(undefined);
    void readWorkChoices(input, arrivingKinds).then(choices => {
      if (reading.current !== sequence) return;
      if (choices.length > 1) setPacket(choices);
      else take(choices[0]);
    }, () => {
      if (reading.current === sequence) setMessage("The browser couldn’t read that file.");
    });
  };

  const reset = () => {
    reading.current++;
    setPacket(undefined);
    finishArrivingWork();
    setArrived(undefined);
    setMessage("");
    setOpen(false);
  };
  const finish = () => {
    if (arrived) void forgetWork(arrived.work.id);
    reset();
  };

  if (!open) return null;
  const Receiver = arrived && receivers[arrived.work.kind];
  const chooser = <div className="receive-chooser">
    <input ref={picker} type="file" hidden accept={workFileTypes} aria-label="PDF or file to bring in"
      onChange={event => {
        const file = event.currentTarget.files?.[0];
        event.currentTarget.value = "";
        if (file) read(file);
      }} />
    <button type="button" className="btn" onClick={() => picker.current?.click()}>
      <FileUp size={15} /> {arrived || packet ? "Choose another file" : "Choose file"}
    </button>
  </div>;
  return <FrameContext.Provider value={{
    title: arrived ? "Bring in " + withArticle(arrived.kind.noun) : "Bring in your work",
    subtitle: company.name,
    close: reset,
    chooser,
  }}>
    <WorkDrop onDrop={read} />
    {!arrived ? <Choose message={message} packet={packet} onLink={read} onOpen={setArrived} />
      : company.pending ? <ReceiveFrame><p role="status">Opening {company.name}…</p></ReceiveFrame>
      : Receiver ? <Suspense fallback={<ReceiveFrame><p role="status">Opening {withArticle(arrived.kind.noun)}…</p></ReceiveFrame>}>
        <Receiver key={arrived.work.id + arrived.work.updatedAt} work={arrived.work as KeptWork<never>} files={arrived.files}
          tenant={activeTenant} company={company} finish={finish} />
      </Suspense>
      : <Held arrived={arrived} />}
  </FrameContext.Provider>;
}
