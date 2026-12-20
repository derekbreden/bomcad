import { useEffect, useState } from "react";
import { FileUp, Search } from "lucide-react";
import { workFileTypes } from "./open";
import { keptWorkOf } from "./store";
import type { KeptWork, WorkKind } from "./work";
import "./kept.css";

function pluralizeNoun(noun: string): string {
  if (/[^aeiou]y$/i.test(noun)) return noun.slice(0, -1) + "ies";
  return noun + "s";
}

/** The work of one kind this device keeps, latest first, to find and open again. */
export function SavedWork<Fields>({ kind, detail, state, onOpen }: {
  kind: WorkKind<Fields>;
  /** What tells two of them apart, such as the supplier. */
  detail: (fields: Fields) => string;
  /** Where the work stands, such as its decision. */
  state: (work: KeptWork<Fields>) => string;
  onOpen: (work: KeptWork<Fields>) => void;
}) {
  const [saved, setSaved] = useState<KeptWork<Fields>[]>();
  const [search, setSearch] = useState("");
  useEffect(() => {
    let live = true;
    void keptWorkOf(kind).then(found => { if (live) setSaved(found); });
    return () => { live = false; };
  }, [kind]);
  const plural = pluralizeNoun(kind.noun);
  const wanted = search.trim().toLowerCase();
  const matching = saved?.filter(work => [kind.title(work.draft), detail(work.draft), work.id]
    .some(value => value.toLowerCase().includes(wanted))) ?? [];
  return <section className="kept-saved" aria-labelledby="kept-saved-heading">
    <h2 id="kept-saved-heading">Saved {plural}</h2>
    {saved?.length ? <>
      <label className="kept-search">Find a {kind.noun}
        <span>
          <Search size={15} aria-hidden="true" />
          <input className="input" type="search" value={search} onChange={event => setSearch(event.target.value)} />
        </span>
      </label>
      {matching.length === 0 && <p>No {plural} match that search.</p>}
      <ul>
        {matching.map(work => <li key={work.id}>
          <button type="button" className="kept-saved-row" onClick={() => onOpen(work)}>
            <strong>{kind.title(work.draft)}</strong>
            <span>{detail(work.draft)}</span>
            <span className="kept-saved-state">{state(work)}</span>
          </button>
        </li>)}
      </ul>
    </> : saved && <p>Your {plural} will appear here as you write them.</p>}
  </section>;
}

/** The control that opens a PDF or kept file this tool made. */
export function OpenWorkFile({ label, onOpen }: { label: string; onOpen: (file: File) => void }) {
  return <label className="btn btn-ghost kept-file">
    <FileUp size={15} /> {label}
    <input type="file" accept={workFileTypes} aria-label={label} onChange={event => {
      const file = event.currentTarget.files?.[0];
      event.currentTarget.value = "";
      if (file) onOpen(file);
    }} />
  </label>;
}
