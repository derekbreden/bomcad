import { useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { bomcadApi, formatApiError } from "../../../api/client";
import { arrayBufferToBase64, countOf } from "../../../lib/format";
import { emitNavHints } from "../../../lib/navHints";
import { ReceiveFrame, type ReceiverProps } from "../../../receive/frame";
import { useAppState, useCapabilities } from "../../../state/AppStateContext";
import { cuttingProblem, size, title, type Plate } from "./drawing";
import { PlatePlan } from "./PlatePlan";
import { designFile } from "./plateWork";
import "./plate.css";

/**
 * Brings a plate into the company's CAD: its design file goes into the vault as a working drawing,
 * and the plate studio opens on it, ready to use with a bill of materials.
 */
export function PlateReceiver({ work, tenant, company, finish }: ReceiverProps<Plate>) {
  const { navigate } = useAppState();
  const caps = useCapabilities();
  const client = useQueryClient();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const plate = work.draft;
  const problem = cuttingProblem(plate);

  async function bringIn() {
    if (busy) return;
    setBusy(true);
    setError("");
    try {
      const file = designFile(plate, work);
      await bomcadApi.uploadTenantFile(tenant, {
        filename: file.name, mime_type: "application/json", company: company.code,
        content_base64: arrayBufferToBase64(await file.arrayBuffer()), revision: plate.revision,
        linked_entity_kind: "drawing", pdm_state: "in_work",
      });
      await client.invalidateQueries({ queryKey: ["tenant-files", tenant] });
      emitNavHints({ "bomcad.parts.plate": "1", "bomcad.parts.plateDesign": JSON.stringify(plate) });
      navigate("eng.parts");
      finish();
    } catch (err) {
      setError(formatApiError(err).message);
      setBusy(false);
    }
  }

  return <ReceiveFrame busy={busy} actions={caps.can_edit_engineering_master &&
    <button type="button" className="btn btn-primary" disabled={busy} onClick={() => void bringIn()}>
      {busy ? "Saving…" : "Save to vault"}
    </button>}>
    <section className="receive-summary" aria-label="Plate">
      <h3>{title(plate)}</h3>
      <p className="cell-muted">{size(plate)} · {plate.material || "No material"} · {countOf(plate.holes.length, "through hole")}</p>
    </section>
    <div className="plate-stage receive-plate"><PlatePlan plate={plate} /></div>
    {problem && <p>{problem}</p>}
    {!caps.can_edit_engineering_master && <p role="alert">Ask someone who can change drawings in {company.name} to bring this plate in.</p>}
    {error && <p role="alert">{error}</p>}
  </ReceiveFrame>;
}
