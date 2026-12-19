import { useEffect, useRef, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { FolderOpen } from "lucide-react";
import { bomcadApi, formatApiError } from "../../api/client";
import { fileDigest } from "../../kept/store";
import { arrayBufferToBase64 } from "../../lib/format";
import { emitNavHints } from "../../lib/navHints";
import { ReceiveFrame, type ReceiverProps } from "../../receive/frame";
import { useAppState, useCapabilities } from "../../state/AppStateContext";
import { dimensionLabels, dimensionText, modelSizeText } from "./dimensions";
import { fitReading } from "./ModelSpacing";
import type { FitCheck } from "./fitCheckWork";

/**
 * Brings a fit check into the company's CAD: the model it measured goes into the vault, the
 * vault records a clearance scan of it, and Fit & Checks opens on that model. The model comes
 * from the tool's tab, or the person chooses it and its fingerprint confirms it is the same one.
 */
export function FitCheckReceiver({ work, files, tenant, company, finish }: ReceiverProps<FitCheck>) {
  const { navigate, pushToast } = useAppState();
  const caps = useCapabilities();
  const client = useQueryClient();
  const picker = useRef<HTMLInputElement>(null);
  const check = work.draft;
  const [model, setModel] = useState<File>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  useEffect(() => {
    let live = true;
    void Promise.all(files.map(async file => (await fileDigest(file)) === check.model.digest ? file : undefined))
      .then(found => { if (live) setModel(found.find(Boolean)); });
    return () => { live = false; };
  }, [files, check.model.digest]);

  async function bringIn() {
    if (!model || busy) return;
    setBusy(true);
    setError("");
    try {
      const uploaded = await bomcadApi.uploadTenantFile(tenant, {
        filename: model.name, mime_type: model.type || "model/step", company: company.code,
        content_base64: arrayBufferToBase64(await model.arrayBuffer()),
      });
      await client.invalidateQueries({ queryKey: ["tenant-files", tenant] });
      try {
        await bomcadApi.runCadClashScan(tenant, { company: company.code, file_id: uploaded.file_id });
        await client.invalidateQueries({ queryKey: ["cad-fit-runs", tenant] });
      } catch (err) {
        pushToast({ tone: "warn", title: `${model.name} is in the vault`, detail: "Scan it for clashes from Fit & Checks. " + formatApiError(err).message });
      }
      emitNavHints({ "bomcad.fit.focusFileId": uploaded.file_id });
      navigate("eng.fit");
      finish();
    } catch (err) {
      setError(formatApiError(err).message);
      setBusy(false);
    }
  }

  return <ReceiveFrame busy={busy} actions={model && caps.can_edit_engineering_master &&
    <button type="button" className="btn btn-primary" disabled={busy} onClick={() => void bringIn()}>
      {busy ? "Saving…" : "Save model to vault"}
    </button>}>
    <section className="receive-summary" aria-label="Fit check">
      <h3>{check.layout ? `${check.layout.moving} against ${check.layout.fixed}` : check.model.name}</h3>
      {check.layout && <p className="cell-muted">{check.model.name}</p>}
      {check.size?.dimension && <p>{dimensionLabels[check.size.dimension.kind]} · {dimensionText(check.size.dimension, check.size.unit)}</p>}
      {check.size && <p>{check.size.solid || "Whole model"} · {modelSizeText(check.size)}</p>}
      {check.layout && <p>{fitReading(check.layout, check.before)}</p>}
    </section>
    {!model && <>
      <p>Choose {check.model.name}, the model this fit check measured.</p>
      <input ref={picker} type="file" hidden accept=".step,.stp" aria-label="Model the fit check measured" onChange={event => {
        const file = event.currentTarget.files?.[0];
        event.currentTarget.value = "";
        if (!file) return;
        void fileDigest(file).then(found => {
          if (found === check.model.digest) {
            setModel(file);
            setError("");
          } else setError(`${file.name} isn’t the model this fit check measured.`);
        });
      }} />
      <button type="button" className="btn" onClick={() => picker.current?.click()}><FolderOpen size={15} /> Choose model</button>
    </>}
    {model && !caps.can_edit_engineering_master && <p role="alert">Ask someone who can change parts in {company.name} to bring this model in.</p>}
    {error && <p role="alert">{error}</p>}
  </ReceiveFrame>;
}
