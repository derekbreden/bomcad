import { useState } from "react";
import { DrawerModal } from "../../components/DrawerModal";
import { formatMoney, todayIsoDate } from "../../lib/format";
import { useAppState } from "../../state/AppStateContext";
import { CounterItemChoices } from "./CounterBasket";
import { useCounterCredits, type AvailableCredit } from "./CounterCreditPicker";
import type { CounterItem } from "./CounterSale";

interface Props {
  id: string;
  company: string;
  currency: string;
  loading: boolean;
  failed: boolean;
  pending: boolean;
  find: (search: string) => CounterItem[];
  onPick: (item: CounterItem, credit: AvailableCredit) => void;
  onClose: () => void;
}

export function ChooseReplacement({ id, company, currency, loading, failed, pending, find, onPick, onClose }: Props) {
  const { activeTenant } = useAppState();
  const [search, setSearch] = useState("");
  const choices = useCounterCredits(activeTenant, company, currency, todayIsoDate(), !pending);
  const credit = choices.data?.find(memo => memo.credit_id === id);
  const items = credit && !loading && !failed ? find(search) : [];
  return <DrawerModal open title="Choose a replacement" onClose={onClose} width="md"
    footer={<button type="button" className="btn" onClick={onClose}>Back to shelf</button>}>
    {pending ? <p role="alert">Check the last payment on the shelf before starting another sale.</p>
      : failed ? <p role="alert">Couldn’t load the shelf.</p>
      : choices.isError ? <>
        <p role="alert">Couldn’t check store credit.</p>
        <button type="button" className="btn" onClick={() => void choices.refetch()}>Retry</button>
      </> : loading || choices.isPending || choices.isFetching ? <p role="status">Checking stock and credit…</p>
      : !credit ? <p role="alert">Credit {id} is no longer available for this sale.</p>
      : <div className="stock-credit-options">
        <div className="stock-entry-row">
          <div><strong>{credit.customer_name}</strong><div className="cell-muted">{id}</div></div>
          <strong className="money">{formatMoney(credit.available, currency)} credit</strong>
        </div>
        <label className="field">Find a replacement
          <input className="input" type="search" autoFocus autoComplete="off" value={search}
            placeholder="Item or location" onChange={event => setSearch(event.target.value)} />
        </label>
        {items.length ? <CounterItemChoices items={items} currency={currency} onPick={item => onPick(item, credit)} />
          : <p role="status">{search.trim() ? "No available items match." : "No stock available."}</p>}
      </div>}
  </DrawerModal>;
}
