import { useEffect, useRef, useState, useSyncExternalStore } from "react";
import { Download, FileUp } from "lucide-react";
import { workLink } from "../../kept/link";
import { OpenInWorkspace } from "../../kept/OpenInWorkspace";
import { readWorkInput, workFileTypes } from "../../kept/open";
import { saveFile } from "../../kept/save";
import { ShareWork } from "../../kept/ShareWork";
import { keepOpened } from "../../kept/store";
import { useWorkDrop } from "../../kept/useKeptWork";
import { countOf } from "../../lib/format";
import { stockAddress, subscribeYourStock, yourStock } from "../../lib/yourStock";
import { useAppState } from "../../state/AppStateContext";
import { stockCounts } from "./stockCounts";
import "./SalesQuotes.css";

/** Carries the person's own stock into their company, once it has parts. */
export function StockInWorkspace() {
  const work = useSyncExternalStore(subscribeYourStock, yourStock);
  return work?.draft.items.length ? <OpenInWorkspace kind={stockCounts} work={work} /> : null;
}

/**
 * What a person does with their own stock beyond this tab: print the count sheet, send the link
 * or show its code to the other clerk, and open a count sheet or link someone gave them.
 */
export function StockCountActions() {
  const { pushToast } = useAppState();
  const work = useSyncExternalStore(subscribeYourStock, yourStock);
  const [link, setLink] = useState<string>();
  const [codeOpen, setCodeOpen] = useState(false);
  const [printing, setPrinting] = useState(false);
  const anchor = useRef<HTMLSpanElement>(null);
  const items = work?.draft.items.length ?? 0;

  useEffect(() => {
    let live = true;
    setLink(undefined);
    if (work && items) void workLink(stockCounts, work).then(made => { if (live) setLink(made); });
    return () => { live = false; };
  }, [work, items]);

  const open = async (input: File | string) => {
    const incoming = await readWorkInput(input, [stockCounts]).catch(() => undefined);
    if (!incoming) {
      pushToast({ tone: "warn", title: "That isn’t a stock count", detail: "Choose a count sheet or a stock count link made here." });
      return;
    }
    const { work: opened } = await keepOpened(incoming, [stockCounts]);
    window.history.replaceState(window.history.state, "", new URL(stockAddress(opened.id), window.location.href));
    window.location.reload();
  };
  const holding = useWorkDrop(input => void open(input));
  useEffect(() => {
    anchor.current?.closest("main")?.classList.toggle("kept-holding", holding);
  }, [holding]);

  const countSheet = async () => {
    if (!work || !link) return;
    setPrinting(true);
    try {
      const { countSheetPdf } = await import("./countSheet");
      const { blob, filename } = await countSheetPdf(work, link);
      await saveFile(blob, filename);
    } catch {
      pushToast({ tone: "warn", title: "The count sheet couldn’t be made", detail: "Try again in a moment." });
    } finally {
      setPrinting(false);
    }
  };

  return <>
    <span ref={anchor} hidden />
    {items > 0 && work ? <>
      <button type="button" className="btn" disabled={!link || printing} onClick={() => void countSheet()}>
        <Download size={13} />{printing ? "Preparing count sheet…" : "Count sheet"}
      </button>
      <ShareWork link={link} title="Stock count" subtitle={countOf(items, "item") + " · " + work.id} noun="stock count"
        codeOpen={codeOpen} onCodeOpen={setCodeOpen} />
    </> : <label className="btn sq-file">
      <FileUp size={13} /> Open count sheet
      <input type="file" accept={workFileTypes} aria-label="Open count sheet" onChange={event => {
        const file = event.currentTarget.files?.[0];
        event.currentTarget.value = "";
        if (file) void open(file);
      }} />
    </label>}
  </>;
}
