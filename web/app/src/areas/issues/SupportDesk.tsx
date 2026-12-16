import { useEffect, useMemo, useState } from "react";
import { RefreshCw } from "lucide-react";
import type { IssueRecord } from "../../api/issuesClient";
import { formatLocalTimestamp } from "../../lib/format";
import { resolveIssueMemberName } from "./issueLabels";
import { useJobs, visitWhen } from "./work";
import { byUrgency, elapsed, followUp } from "./support";
import "./support.css";

type Row = ReturnType<typeof followUp>;
const headings = ["Overdue calls and replies", "Reply needed", "Check back", "In progress", "Waiting for the customer", "Closed"];

export function useClock() {
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    const interval = setInterval(() => setNow(Date.now()), 30000);
    return () => clearInterval(interval);
  }, []);
  return now;
}

export function contactTime(time: number, now: number) {
  const date = new Date(time);
  const today = new Date(now);
  const clock = date.toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" });
  const tomorrow = new Date(today);
  tomorrow.setDate(today.getDate() + 1);
  const day = date.toDateString() === today.toDateString() ? "Today" :
    date.toDateString() === tomorrow.toDateString() ? "Tomorrow" :
    date.toLocaleDateString(undefined, { month: "short", day: "numeric", year: date.getFullYear() === today.getFullYear() ? undefined : "numeric" });
  return day + " · " + clock;
}

export function PromiseTime({ row, now }: { row: Row; now: number }) {
  if (row.due == null) return null;
  return <strong className={row.late ? "work-hold" : "support-due"} title={new Date(row.due).toLocaleString()}>
    {row.late ? elapsed(row.due, now) + " overdue" : contactTime(row.due, now)}
  </strong>;
}

export function WaitingTime({ row, now }: { row: Row; now: number }) {
  return <small title={formatLocalTimestamp(new Date(row.since).toISOString())}>
    {row.context} · {elapsed(row.since, now)}
  </small>;
}

type Props = {
  tickets: IssueRecord[];
  members: Map<string, string>;
  onOpen: (key: string) => void;
  onCreate?: () => void;
  refreshing: boolean;
  error: boolean;
  refresh: () => void;
};

export function SupportDesk({ tickets, members, onOpen, onCreate, refreshing, error, refresh }: Props) {
  const now = useClock();
  const [filter, setFilter] = useState("open");
  const [search, setSearch] = useState("");
  const rows = useMemo(() => tickets.map(i => followUp(i, now)).sort(byUrgency), [tickets, now]);
  const hasVisits = rows.some(row => row.visit && !row.closed);
  const jobs = useJobs(hasVisits);
  const returns = useMemo(() => new Map((jobs.data ?? []).flatMap(({visit}) => {
    const link = visit.appointment?.return_visit;
    return link ? [[visit.visit_id, {ticket:link.ticket_key, when:visitWhen(visit), crew:visit.crew_id}] as const] : [];
  })), [jobs.data]);
  const stopFor = (row: Row) => {
    const stop = row.visit?.visit_id && returns.get(row.visit.visit_id);
    return stop && stop.ticket === row.issue.key ? stop : undefined;
  };
  const needle = search.trim().toLocaleLowerCase();
  const owner = (row: Row) => resolveIssueMemberName(row.issue.assignee_id, members);
  const visible = rows.filter(row => {
    if (row.closed !== (filter === "closed")) return false;
    if (filter === "returns" && !row.visit || filter === "promises" && !row.promise || filter === "unassigned" && row.issue.assignee_id ||
        filter === "waiting" && !row.waiting || filter === "late" && !row.late) return false;
    return !needle || [row.issue.key, stopFor(row)?.crew, stopFor(row)?.when, row.visit?.visit_id, row.issue.title, owner(row), row.promise?.by, row.promise?.next_step, row.label,
      row.message && "Request #" + row.message.request].some(s => s?.toLocaleLowerCase().includes(needle));
  });
  if (error) return <p role="alert">Couldn’t check for replies. <button className="btn-link" onClick={refresh}>Retry</button></p>;
  if (!tickets.length && refreshing) return <p role="status">Checking open requests…</p>;
  return <section className="support-desk" aria-label="Support follow-ups">
    <div className="support-tools">
      <select aria-label="Follow-up list" className="select" value={filter} onChange={e => setFilter(e.target.value)}>
        <option value="open">Open tickets</option>
        <option value="promises">Promises</option>
        {(hasVisits || filter === "returns") && <option value="returns">Return visits</option>}
        <option value="late">Overdue</option>
        <option value="unassigned">Unassigned</option>
        <option value="waiting">Waiting</option>
        <option value="closed">Closed</option>
      </select>
      <input aria-label="Find a follow-up" className="input" type="search" placeholder="Ticket, request or owner" value={search}
        onChange={e => setSearch(e.target.value)} />
      <button type="button" className="btn btn-icon" aria-label="Refresh follow-ups" disabled={refreshing} onClick={() => { refresh(); if (hasVisits) void jobs.refetch(); }}>
        <RefreshCw size={14} />
      </button>
    </div>
    {visible.map((row, index) => {
      const { issue, group, promise, message } = row;
      const stop = stopFor(row);
      return <div key={issue.key}>
        {group !== visible[index - 1]?.group && <h3>{headings[group]}</h3>}
        <button type="button" className="support-row" onClick={() => onOpen(issue.key)}>
          <span className="support-subject">
            <strong>{issue.title}</strong>
            <small><span>{issue.key}</span>{message && " · Request #" + message.request} · {owner(row)}</small>
          </span>
          <span className="support-action">
            <strong>{row.label}</strong>
            <WaitingTime row={row} now={now} />
            {stop && row.visit?.status === "scheduled" && <small>{stop.when} · {stop.crew || "Unassigned"}</small>}
            {!!issue.blocked_by?.length && <small className="work-hold">Blocked by {issue.blocked_by.join(", ")}</small>}
          </span>
          {promise && <span className="support-promise">
            <PromiseTime row={row} now={now} />
            <span>{promise.next_step}{promise.by !== owner(row) && " · " + promise.by}</span>
          </span>}
        </button>
      </div>;
    })}
    {!visible.length && <div className="work-detail">
      {needle || filter !== "open" ? <>
        <p>{needle ? "No matches in this list." : filter === "late" ? "No overdue promises." : "No tickets in this list."}</p>
        <button className="btn-link" onClick={() => { setSearch(""); setFilter("open"); }}>Show open tickets</button>
      </> : <>
        <p>{tickets.length ? "No open requests." : "Start with a customer’s question."}</p>
        {onCreate && <button className="btn-link" onClick={onCreate}>New support ticket</button>}
      </>}
    </div>}
  </section>;
}
