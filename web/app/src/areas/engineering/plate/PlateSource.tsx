import { useRef, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { FileUp, FolderOpen, Save } from "lucide-react";
import { bomcadApi } from "../../../api/client";
import { arrayBufferToBase64, formatShortDate } from "../../../lib/format";
import type { TenantFileMeta } from "../../../types/domain";
import { drawingName, readPlate, revisions, title, type Plate } from "./drawing";
import { missingUnits, readDxf } from "./dxf";
import { download } from "./PlateFiles";
import { Measure } from "./PlateFields";
import { PlatePlan } from "./PlatePlan";

export type Vault = { tenant: string; company: string; files: TenantFileMeta[]; write: boolean };
type Candidate = { plate: Plate; dxf?: string };

export function PlateSource({ plate, vault, accept, close }: {
  plate: Plate; vault?: Vault; accept: (drawing: Plate) => void; close: () => void;
}) {
  const picker = useRef<HTMLInputElement>(null);
  const client = useQueryClient();
  const [pending, setPending] = useState<Candidate>();
  const [ambiguous, setAmbiguous] = useState<{ name: string; text: string }>();
  const [message, setMessage] = useState("");
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const files = vault?.files.filter(f => /\.(?:plate\.json|dxf)$/i.test(f.filename) &&
    (!f.company || f.company === vault.company)) ?? [];
  function loadText(name: string, text: string, unit?: "mm" | "in") {
    setAmbiguous(undefined);
    setMessage("");
    setError("");
    setPending(undefined);
    try {
      if (/\.dxf$/i.test(name)) {
        const source = readDxf(text, name, unit);
        setPending({ plate: source.plate, dxf: "DXF · " + source.unit + " · Lower left (" + source.left + ", " + source.bottom + ") becomes (0, 0) mm." });
      } else setPending({ plate: readPlate(JSON.parse(text)) });
    } catch (error) {
      if (error instanceof Error && error.message === missingUnits) setAmbiguous({ name, text });
      else setError(error instanceof Error && !(error instanceof SyntaxError) ? error.message : "Choose a DXF drawing or a Bomcad plate design file.");
    }
  }
  async function load(file: File | TenantFileMeta) {
    setError("");
    setMessage("");
    setPending(undefined);
    setAmbiguous(undefined);
    setBusy(true);
    try {
      if ((file instanceof File ? file.size : file.size_bytes) > 4_000_000) throw Error("Choose a drawing under 4 MB.");
      if (file instanceof File) loadText(file.name, await file.text());
      else if (vault) {
        const bytes = await bomcadApi.fetchBinary(bomcadApi.getTenantFileUrl(vault.tenant, file.file_id));
        loadText(file.filename, new TextDecoder().decode(bytes));
      }
    } catch (error) { setError(error instanceof Error ? error.message : "Couldn’t open the drawing."); }
    finally { setBusy(false); }
  }

  async function saveVault() {
    if (!vault?.write || busy) return;
    setError("");
    setMessage("");
    setBusy(true);
    try {
      const drawing = readPlate(plate);
      const name = drawingName(drawing) + ".plate.json";
      const bytes = new TextEncoder().encode(JSON.stringify(drawing, null, 2));
      await bomcadApi.uploadTenantFile(vault.tenant, {
        filename: name, mime_type: "application/json", company: vault.company,
        content_base64: arrayBufferToBase64(bytes.buffer), revision: drawing.revision,
        linked_entity_kind: "drawing", pdm_state: "in_work",
      });
      await client.invalidateQueries({ queryKey: ["tenant-files", vault.tenant] });
      setMessage("Saved " + name + " to the vault as a working drawing.");
    } catch (error) { setError(error instanceof Error ? error.message : "Couldn’t save the drawing to this company."); }
    finally { setBusy(false); }
  }
  const edits = pending ? revisions(plate, pending.plate) : [];
  return <div className="plate-source">
    <div className="plate-line">
      <button type="button" className="btn" disabled={busy} onClick={() => picker.current?.click()}>
        <FolderOpen size={14}/> Choose DXF or design
      </button>
      <input type="file" ref={picker} hidden accept=".dxf,.json" aria-label="Open DXF or plate design"
        onChange={e => { const file = e.target.files?.[0]; e.target.value = ""; if (file) void load(file); }}/>
      {!!files.length && <select aria-label="Vault drawing" className="select" value="" disabled={busy}
        onChange={e => {
          const file = files.find(f => f.file_id === e.target.value);
          if (file) void load(file);
        }}>
        <option value="">From vault</option>
        {files.map(f => <option value={f.file_id} key={f.file_id}>
          {f.filename} · {f.uploaded_at ? formatShortDate(f.uploaded_at, true) : f.file_id}
        </option>)}
      </select>}
      <span className="plate-push"/>
      <button type="button" className="btn-link" onClick={close}>Back to plate</button>
    </div>
    {busy && <p role="status">Working…</p>}
    {error && <p role="alert">{error}</p>}
    {message && <p role="status">{message}</p>}
    {ambiguous ? <div className="plate-line">
      {missingUnits}
      {(["mm", "in"] as const).map(unit => <button type="button" className="btn" key={unit}
        onClick={() => loadText(ambiguous.name, ambiguous.text, unit)}>{unit === "mm" ? "Millimetres" : "Inches"}</button>)}
    </div> : pending ? <div className="plate-work">
      <div className="plate-stage">
        <PlatePlan plate={pending.plate} reference={plate} />
      </div>
      <div className="plate-side">
        <strong>{title(pending.plate)}</strong>
        <p>Current holes in dashed amber · Proposed holes in blue</p>
        {pending.dxf && <>
          <p>{pending.dxf} Set the stock and minimum wall for this flat profile.</p>
          <div className="plate-fields">
            <label>Thickness<Measure label="DXF thickness" value={pending.plate.thickness}
              change={thickness => setPending({ ...pending, plate: { ...pending.plate, thickness } })}/></label>
            <label>Min wall<Measure label="DXF minimum wall" minimum={0} value={pending.plate.minWall}
              change={minWall => setPending({ ...pending, plate: { ...pending.plate, minWall } })}/></label>
            <label>Material<input className="input" maxLength={60} value={pending.plate.material}
              onChange={e => setPending({ ...pending, plate: { ...pending.plate, material: e.target.value } })}/></label>
          </div>
        </>}
        {edits.length ? <ul>{edits.map((v, i) => <li key={i}>{v}</li>)}</ul> : <p>Matching dimensions and positions.</p>}
        <button type="button" className="btn btn-primary" onClick={() => accept(pending.plate)}>Use drawing</button>
      </div>
    </div> : <div className="plate-source-info">
      <section>
        <h3>From CAD</h3>
        <p>Open a 2D DXF with one rectangular outline and circles for through holes. Use four lines or a closed lightweight polyline.</p>
      </section>
      <section>
        <h3>Work with a person or agent</h3>
        <p>Share the design file. Edit hole coordinates, pin positions or dimensions in mm, keep the IDs and change the revision. Open the returned file to compare it here.</p>
        <button type="button" className="btn" onClick={() => {
          try { download(plate, "plate.json"); } catch (err) { setError(err instanceof Error ? err.message : "Check the drawing."); }
        }}><Save size={14}/> Download design</button>
      </section>
      {vault?.write && <section>
        <h3>Company vault</h3>
        <p>Share {title(plate)} as a new working drawing in {vault.company}. The released part stays unchanged.</p>
        <button type="button" className="btn" disabled={busy} onClick={() => void saveVault()}><FileUp size={14}/> Save to vault</button>
      </section>}
    </div>}
  </div>;
}
