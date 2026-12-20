import { useEffect, useState } from "react";
import { Check, Download, Printer, Share2 } from "lucide-react";
import { saveFile } from "../../../kept/save";
import { printDocument } from "../../../lib/printDocument";
import { salesCopyHtml, salesCopyStem, type SalesCustomerCopy } from "../SalesCustomerCopy";

export function CustomerPdfActions({ file, failed, copies, primary = true, onIssue }: {
  file?: File;
  failed?: boolean;
  copies?: SalesCustomerCopy[];
  primary?: boolean;
  onIssue: (message: string) => void;
}) {
  const [downloaded, setDownloaded] = useState(false);
  const [shareFallback, setShareFallback] = useState(false);
  useEffect(() => {
    setDownloaded(false);
    setShareFallback(false);
  }, [file]);
  const count = copies?.length ?? 0;
  const share = Boolean(
    file && typeof navigator.share === "function" && typeof navigator.canShare === "function" && navigator.canShare({ files: [file] }),
  );
  const downloadClass = primary ? "btn btn-primary" : "btn";
  const triggerDownload = async (target: File) => {
    onIssue("");
    const saved = await saveFile(target, target.name);
    if (saved) setDownloaded(true);
  };
  return <>
    {file ? <button type="button" className={downloadClass} onClick={() => void triggerDownload(file)}>
      <Download size={15} /> {count > 1 ? `Download all ${count} as PDF` : "Download PDF"}
    </button> : !failed && <button type="button" className={downloadClass} disabled>Preparing PDF…</button>}
    {share && file && <button type="button" className="btn" onClick={async () => {
      onIssue("");
      if (shareFallback) {
        await triggerDownload(file);
        return;
      }
      try {
        await navigator.share({ files: [file] });
      } catch (error) {
        if (error instanceof DOMException && error.name === "AbortError") return;
        setShareFallback(true);
        await triggerDownload(file);
      }
    }}>
      {shareFallback && downloaded
        ? <><Check size={15} /> PDF downloaded</>
        : <><Share2 size={15} /> {count > 1 ? `Share all ${count} as PDF` : "Share PDF"}</>}
    </button>}
    {copies && <button type="button" className="btn" onClick={() => {
      const [first] = copies;
      const title = file?.name.replace(/\.pdf$/, "") ?? salesCopyStem(first.customer, first.job, first.number, first.revision);
      const printed = printDocument(salesCopyHtml(...copies), title);
      onIssue(printed ? "" : "The print window couldn’t open. Allow pop-ups to print.");
    }}><Printer size={15} /> {failed ? "Print or save PDF" : "Print"}</button>}
    {downloaded && !shareFallback && <span className="kept-status" role="status"><Check size={14} /> PDF downloaded</span>}
  </>;
}
