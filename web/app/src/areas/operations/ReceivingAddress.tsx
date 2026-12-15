import { useState, type FormEvent } from "react";
import { bomcadApi, formatApiError } from "../../api/client";
import { DrawerModal } from "../../components/DrawerModal";
import type { PlantRecord } from "../../types/domain";

interface Props {
  tenant: string;
  plant: { id: string; version?: number; data: PlantRecord };
  order: string;
  close: () => void;
  download: () => Promise<void>;
}

export function ReceivingAddress({ tenant, plant, order, close, download }: Props) {
  const [error, setError] = useState("");
  const [pending, setPending] = useState(false);
  const record = plant.data;
  const address = record.address;
  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const values = new FormData(event.currentTarget);
    const entry = (name: string) => String(values.get(name) ?? "").trim();
    const street = entry("street"), city = entry("city");
    if (!street || !city) {
      setError("Enter the receiving street and city.");
      return;
    }
    setPending(true);
    try {
      const payload = {
        ...record,
        address: { ...address, street, city, state: entry("state"), postal_code: entry("postal_code"),
          country_iso2: record.country_iso2 },
      };
      if (plant.version == null) await bomcadApi.createMaster(tenant, "plants", payload);
      else await bomcadApi.updateMaster(tenant, "plants", plant.id, plant.version, payload);
      await download();
    } catch (err) {
      setError(formatApiError(err).message);
      setPending(false);
    }
  }
  return <DrawerModal open onClose={() => !pending && close()} title="Where should the supplier deliver?"
    subtitle={order + " · " + record.name + " · " + record.country_iso2} width="sm"
    footer={<>
      <button className="btn" disabled={pending} onClick={close}>Cancel</button>
      <button className="btn btn-primary" form="receiving-address" type="submit" disabled={pending}>
        {pending ? "Preparing…" : "Save address and download PDF"}
      </button>
    </>}>
    <form className="form-grid" id="receiving-address" onSubmit={submit}>
      <p style={{ gridColumn: "1 / -1" }}>This address will also appear on future purchase orders for {record.name}.</p>
      <label className="field" style={{ gridColumn: "1 / -1" }}>Street address
        <input autoFocus required className="input" name="street" defaultValue={address?.street} /></label>
      <label className="field" style={{ gridColumn: "1 / -1" }}>City
        <input required className="input" name="city" defaultValue={address?.city} /></label>
      <label className="field">State or province
        <input className="input" name="state" defaultValue={address?.state} /></label>
      <label className="field">Postal code
        <input className="input" name="postal_code" defaultValue={address?.postal_code} /></label>
      {error && <p role="alert" style={{ gridColumn: "1 / -1" }}>{error}</p>}
    </form>
  </DrawerModal>;
}
