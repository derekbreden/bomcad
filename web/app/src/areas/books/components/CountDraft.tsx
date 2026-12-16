import { useMemo, useState } from "react";
import { inBrowserSample } from "../../../lib/browserSample";
import { useAppState } from "../../../state/AppStateContext";
import type { CounterDay } from "../counterDays";

type Tender = "Cash" | "Card";
const blank = { opening: "", removed: "", counted: "", payments: "" };
type Count = typeof blank;

function storage() {
  return inBrowserSample ? sessionStorage : localStorage;
}

function read(key: string) {
  try {
    const value = key && storage().getItem(key);
    if (!value) return { key, count: blank, error: "" };
    const count: Count = JSON.parse(value);
    if (count && Object.keys(blank).every(k => typeof count[k as keyof Count] === "string")) {
      return { key, count, error: "" };
    }
  } catch {
    // Keep counting available when the browser blocks storage.
  }
  return { key, count: blank, error: "Couldn’t read the saved draft. Enter the count again." };
}

function paymentList(day: CounterDay, tender: Tender) {
  const receipts = day.entries.filter(e => e.kind === tender)
    .map(e => [e.id, String(e.amount - (e.used ?? 0n))]).sort(([a], [b]) => a.localeCompare(b));
  return JSON.stringify([String(tender === "Cash" ? day.cash : day.card), receipts]);
}

export function useCountDraft(day: CounterDay | undefined, tender: Tender) {
  const { activeTenant, authUser } = useAppState();
  const user = inBrowserSample ? "sample" : authUser?.email.trim().toLowerCase() || (authUser?.localOwner ? "owner" : "");
  const key = day && activeTenant && user ? "bomcad.count." +
    JSON.stringify([activeTenant, user, day.company, day.date, day.plant, day.currency, tender]) : "";
  const payments = useMemo(() => day ? paymentList(day, tender) : "", [day, tender]);
  const [draft, setDraft] = useState(() => read(key));
  if (draft.key !== key) setDraft(read(key));
  const { count, error } = draft;
  const changed = !!count.counted && payments !== count.payments;
  function save(next: Count) {
    const entered = next.opening || next.removed || next.counted;
    let saved = false;
    if (key) {
      try {
        if (entered) storage().setItem(key, JSON.stringify(next));
        else storage().removeItem(key);
        saved = true;
      } catch {
        // The count still works while this view is open.
      }
    }
    setDraft({ key, count: next, error: saved ? "" : "Couldn’t save this draft. Print the count before leaving." });
  }
  return {
    tender, count, changed, error,
    update: (field: "opening" | "removed" | "counted", value: string) =>
      save({ ...count, [field]: value, payments: field === "counted" ? payments : count.payments }),
    confirm: () => save({ ...count, payments }),
    clear: () => save(blank),
  };
}

export function CountDraft({ draft, ready }: { draft: ReturnType<typeof useCountDraft>; ready: boolean }) {
  const { tender, count, changed, error } = draft;
  const cash = tender === "Cash";
  const entered = count.counted || count.opening || count.removed;
  return <>
    {ready && changed && <div role="alert">
      {cash ? "Cash payments changed. Recount the drawer." : "Card payments changed. Check the terminal total again."}{" "}
      <button type="button" className="btn-link" onClick={draft.confirm}>
        {cash ? "I recounted the cash" : "I checked the terminal"}
      </button>
    </div>}
    {error ? <div role="alert">{error}</div> : entered && <div className="cell-muted">
      {inBrowserSample ? "Draft saved in this tab" : "Draft saved in this browser"} ·{" "}
      <button type="button" className="btn-link" onClick={draft.clear}>Clear {cash ? "cash" : "card"} draft</button>
    </div>}
  </>;
}
