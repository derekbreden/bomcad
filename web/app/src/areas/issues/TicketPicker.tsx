import type { IssueRelation } from "../../api/issuesClient";
import { RELATION_LABELS, RELATION_OPTIONS, formatIssueStatusLabel } from "./issueLabels";
import { ticketMatch, useTicketSearch } from "./ticketSearch";
import "./work.css";

export type TicketReference = { targetKey: string; relation: IssueRelation };
export const emptyReference: TicketReference = { targetKey: "", relation: "relates_to" };

export function linkedTicket({ targetKey, relation }: TicketReference) {
  const key = targetKey.trim().toUpperCase();
  if (/^[A-Z][A-Z0-9]{1,9}-\d+$/.test(key)) return { kind: "issue" as const, target_key: key, relation };
}

export function TicketPicker({ tenant, current, value, onChange, suggestion = "" }: {
  tenant: string;
  current?: string;
  value: TicketReference;
  onChange: (next: TicketReference) => void;
  suggestion?: string;
}) {
  const input = value.targetKey.trim();
  const query = input || suggestion.trim();
  const search = useTicketSearch(tenant, query, 8);
  const results = search.data?.items?.filter((item) => item.key !== current) ?? [];
  const exact = results.find((item) => item.key === input.toUpperCase());
  return (
    <div className="ticket-picker">
      <div className="ticket-picker-fields">
        <select className="select" aria-label="Ticket link relation" value={value.relation}
          onChange={(e) => onChange({ ...value, relation: e.target.value as IssueRelation })}>
          {RELATION_OPTIONS.map((r) => <option key={r} value={r}>{RELATION_LABELS[r]}</option>)}
        </select>
        <input className="input" aria-label="Ticket key or title" placeholder="Search tickets" value={value.targetKey}
          onChange={(e) => onChange({ ...value, targetKey: e.target.value })} />
      </div>
      {exact ? <div className="cell-muted">{exact.title} · {formatIssueStatusLabel(exact.status)}</div> :
        results.map((item) => (
          <button className="work-related" type="button" key={item.key} onClick={() => onChange({ ...value, targetKey: item.key })}>
            <span>
              <small>{[item.key, formatIssueStatusLabel(item.status), ticketMatch(item, search.data, query)].filter(Boolean).join(" · ")}</small>
              {item.title}
            </span>
          </button>
        ))}
      {search.failed && <span role="alert">Couldn’t search tickets. Enter the ticket key.</span>}
      {input && search.data && !results.length && <span className="cell-muted">
        {current === input.toUpperCase() ? "Choose a different ticket." : "No matching ticket."}
      </span>}
    </div>
  );
}
