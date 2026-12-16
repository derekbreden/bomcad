import { useState } from "react";
import { createPortal } from "react-dom";
import { Copy, Printer } from "lucide-react";
import { DrawerModal } from "../../components/DrawerModal";
import { formatShortDate } from "../../lib/format";
import { useAppState } from "../../state/AppStateContext";
import { customerSchedule } from "./agreements";
import type { Job, useWork } from "./work";

const date = (s: string) => new Date(s + "T00:00:00Z").toLocaleDateString("en-US", {
  weekday: "short", month: "short", day: "numeric", year: "numeric", timeZone: "UTC",
});

export function CustomerSchedule({work, stops}: {work: ReturnType<typeof useWork>; stops: Job[]}) {
  const [open, setOpen] = useState(false);
  const [result, setResult] = useState<"copied" | "manual">();
  const {activeTenantObj} = useAppState();
  const {customer,location,name} = stops[0];
  const company = activeTenantObj?.legal_name;
  const {jobs} = work;
  const rows = customerSchedule(stops);
  const prepared = "As of " + new Date(jobs.dataUpdatedAt).toLocaleString();
  const available = !jobs.isFetching && !jobs.isPaused && !jobs.isError;
  const text = [company, "Service schedule · " + prepared, customer, location, name, ...rows.map(row =>
    [date(row.date), row.time, row.status, row.original && "Moved from " + date(row.original)].filter(Boolean).join(" · "))].filter(Boolean).join("\n");
  const copy = async () => {
    try { await navigator.clipboard.writeText(text); setResult("copied"); }
    catch { setResult("manual"); }
  };
  const table = <table className="season-copy">
    <thead><tr><th colSpan={2}><small>{company}</small><h2>Service schedule</h2>
      <strong>{customer}</strong>{location && <div>{location}</div>}<div>{name}</div><small>{prepared}</small></th></tr></thead>
    <tbody>{rows.map((row,index) => <tr key={index}>
      <td>{date(row.date)}{row.original && <small>Moved from {formatShortDate(row.original,true)}</small>}</td>
      <td>{row.status}{row.time && <small>{row.time}</small>}</td>
    </tr>)}</tbody>
  </table>;
  return <>
    <button className="btn-link" onClick={() => { setOpen(true); setResult(undefined); void jobs.refetch(); }}>Customer copy</button>
    {open && <DrawerModal open title="Customer copy" onClose={() => setOpen(false)}
      footer={available && <>
        <button className="btn" onClick={() => window.print()}><Printer size={15} />Print</button>
        <button className="btn btn-primary" onClick={() => void copy()}>
          <Copy size={15} />{result === "copied" ? "Copied" : "Copy schedule"}</button>
      </>}>
      {available ? <>
        {result === "manual" && <textarea className="textarea" aria-label="Copy schedule" readOnly autoFocus value={text}
          onFocus={e => e.target.select()} />}
        {table}
        {createPortal(<article className="service-print season-paper">{table}</article>, document.body)}
      </> : jobs.isFetching ? <p>Checking the latest dates…</p> : <p role="alert">Reconnect to check the schedule.</p>}
    </DrawerModal>}
  </>;
}
