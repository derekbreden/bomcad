import { useEffect, useId, useMemo, useState } from "react";
import { Download } from "lucide-react";
import { DrawerModal } from "./DrawerModal";
import { countOf } from "../lib/format";
import { addressLines, labelSheets, type LabelSheet, type MailingAddress } from "../lib/labels/labels";
import "./mailingLabels.css";

const chosenSheet = "bomcad.labels.sheet";

function savedSheet() {
  try {
    return labelSheets.find(sheet => sheet.id === localStorage.getItem(chosenSheet)) ?? labelSheets[0];
  } catch {
    return labelSheets[0];
  }
}

function useLabelsPdf(labels: string[][], sheet: LabelSheet, start: number) {
  const [pdf, setPdf] = useState<{ key: unknown[]; url: string }>();
  const [attempt, setAttempt] = useState(0);
  const key = useMemo(() => [labels, sheet, start, attempt], [labels, sheet, start, attempt]);
  useEffect(() => {
    if (!labels.length) return;
    let current = true;
    let url = "";
    import("../lib/labels/labelsPdf").then(({ labelsPdf }) => labelsPdf(labels, sheet, start)).then(blob => {
      if (!current) return;
      url = URL.createObjectURL(blob);
      setPdf({ key, url });
    }).catch(() => {
      if (current) setPdf({ key, url: "" });
    });
    return () => {
      current = false;
      if (url) URL.revokeObjectURL(url);
    };
  }, [key, labels, sheet, start]);
  const made = pdf?.key === key ? pdf : undefined;
  return { url: made?.url, failed: made?.url === "", retry: () => setAttempt(n => n + 1) };
}

const across = (inches: number) => `${inches / 8.5 * 100}%`;
const down = (inches: number) => `${inches / 11 * 100}%`;

/** Address labels for a list of people, on the label stock they have, starting at the first unused label. */
export function MailingLabels({ addresses, onClose }: { addresses: MailingAddress[]; onClose: () => void }) {
  const [sheet, setSheet] = useState(savedSheet);
  const [start, setStart] = useState(0);
  const startLabel = useId();
  const perSheet = sheet.columns * sheet.rows;
  const labels = useMemo(() => addresses.map(addressLines).filter(lines => lines.length), [addresses]);
  const unaddressed = addresses.filter(address => !addressLines(address).length);
  const pdf = useLabelsPdf(labels, sheet, start);
  const sheets = Math.ceil((start + labels.length) / perSheet);
  const choose = (id: string) => {
    const next = labelSheets.find(s => s.id === id) ?? labelSheets[0];
    setSheet(next);
    setStart(0);
    try { localStorage.setItem(chosenSheet, next.id); } catch { /* The choice lasts for this visit. */ }
  };
  return <DrawerModal open title="Mailing labels" width="sm" onClose={onClose} testId="mailing-labels"
    subtitle={labels.length ? `${countOf(labels.length, "label")} · ${countOf(sheets, "sheet")}` : "No addresses to print"}
    footer={<>
      <button type="button" className="btn" onClick={onClose}>Done</button>
      {pdf.url
        ? <a className="btn btn-primary" href={pdf.url} download={`Mailing labels (Avery ${sheet.id}).pdf`}><Download size={15} /> Download PDF</a>
        : pdf.failed
        ? <button type="button" className="btn btn-primary" onClick={pdf.retry}>Make the PDF again</button>
        : <button type="button" className="btn btn-primary" disabled>{labels.length ? "Preparing PDF…" : "Download PDF"}</button>}
    </>}>
    <div className="mailing-labels">
      <label className="field">Label sheet
        <select className="select" value={sheet.id} onChange={event => choose(event.target.value)}>
          {labelSheets.map(option => <option key={option.id} value={option.id}>{option.name}</option>)}
        </select>
      </label>
      <div className="field">
        <span id={startLabel}>Start at</span>
        <div className="label-paper" role="group" aria-labelledby={startLabel}>
          {Array.from({ length: perSheet }, (_, i) => {
            const lines = labels[i - start];
            return <button key={i} type="button" className="label-slot" aria-pressed={i === start}
              data-used={i < start || undefined} aria-label={`Label ${i + 1}${lines ? ` · ${lines[0]}` : ""}`}
              style={{
                left: across(sheet.left + i % sheet.columns * sheet.across), width: across(sheet.width),
                top: down(sheet.top + Math.floor(i / sheet.columns) * sheet.down), height: down(sheet.height),
              }}
              onClick={() => setStart(i)}>
              {lines?.map((line, n) => <span key={n}>{line}</span>)}
            </button>;
          })}
        </div>
      </div>
      {unaddressed.length > 0 && <details className="label-unaddressed">
        <summary>No mailing address ({unaddressed.length})</summary>
        <ul>{unaddressed.map((address, i) => <li key={i}>{address.name}</li>)}</ul>
      </details>}
    </div>
  </DrawerModal>;
}
