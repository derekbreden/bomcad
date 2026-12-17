import { useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { DrawerModal } from "../../components/DrawerModal";
import { transferSampleShelfStock } from "./InventorySample";

interface Props {
  name: string;
  tenant: string;
  company: string;
  currency: string;
  part: string;
  plant: string;
  shelf: string;
  available: number;
  kept?: { quantity: string; bench: string };
  onClose: () => void;
}

export function ShelfTransfer({ name, tenant, company, currency, part, plant, shelf, available, kept, onClose }: Props) {
  const client = useQueryClient();
  const [quantity, setQuantity] = useState(kept?.quantity ?? "");
  const [bench, setBench] = useState(kept?.bench ?? "");
  const [error, setError] = useState("");
  const release = !!kept;
  const remaining = release ? available + Number(quantity) : available - Number(quantity);
  const ready = /^\d+$/.test(quantity) && Number(quantity) > 0 && remaining >= 0 && !!bench.trim();
  const action = release ? "Put back" : "Set aside";
  return <DrawerModal open title={action} subtitle={name} onClose={onClose}>
    <form className="stock-entry" onSubmit={event => {
      event.preventDefault();
      if (!ready) return;
      try {
        transferSampleShelfStock(client, { tenant, company, currency, part, plant, shelf, bench, quantity, release });
        onClose();
      } catch (failure) {
        setError(failure instanceof Error ? failure.message : "Couldn’t update the stock copy.");
      }
    }}>
      {kept ? <p>{kept.quantity} at {kept.bench} will go back to {shelf}.</p> : <>
        <label className="field">Quantity to set aside
          <input className="input" type="number" inputMode="numeric" min="1" max={available}
            value={quantity} onChange={event => setQuantity(event.target.value)} />
        </label>
        <label className="field">Where you’ll set it aside
          <input className="input" value={bench} maxLength={80} placeholder="Shelf or bench"
            onChange={event => setBench(event.target.value)} />
        </label>
      </>}
      <div className="stock-entry-summary"><span>Available afterward</span><strong>{remaining >= 0 ? remaining : "—"}</strong></div>
      {error && <p role="alert">{error}</p>}
      <div className="stock-entry-actions">
        <button className="btn btn-ghost" type="button" onClick={onClose}>Cancel</button>
        <button className="btn btn-primary" type="submit" disabled={!ready}>{action}</button>
      </div>
    </form>
  </DrawerModal>;
}
