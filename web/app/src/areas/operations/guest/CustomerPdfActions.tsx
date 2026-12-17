import { Download, Printer, Share2 } from "lucide-react";
import { saveFile } from "../../../kept/save";
import { printDocument } from "../../../lib/printDocument";
import { salesCopyHtml, salesCopyStem, type SalesCustomerCopy } from "../SalesCustomerCopy";

export function CustomerPdfActions({ file, failed, copies, onIssue }: {
  file?: File;
  failed?: boolean;
  copies?: SalesCustomerCopy[];
  onIssue: (message: string) => void;
}) {
  const count = copies?.length ?? 0;
  const share = file && typeof navigator.share === "function" && navigator.canShare?.({ files: [file] });
  return <>
    {file ? <button type="button" className="btn btn-primary" onClick={() => {
      onIssue("");
      void saveFile(file, file.name);
    }}>
      <Download size={15} /> {count > 1 ? `Download all ${count} as PDF` : "Download PDF"}
    </button> : !failed && <button type="button" className="btn btn-primary" disabled>Preparing PDF…</button>}
    {share && <button type="button" className="btn" onClick={async () => {
      onIssue("");
      try {
        await navigator.share({ files: [file] });
      } catch (error) {
        if (!(error instanceof DOMException && error.name === "AbortError")) onIssue("Couldn’t share this file. Download the PDF instead.");
      }
    }}><Share2 size={15} /> {count > 1 ? `Share all ${count} as PDF` : "Share PDF"}</button>}
    {copies && <button type="button" className="btn" onClick={() => {
      const [first] = copies;
      const title = file?.name.replace(/\.pdf$/, "") ?? salesCopyStem(first.customer, first.job, first.number, first.revision);
      const printed = printDocument(salesCopyHtml(...copies), title);
      onIssue(printed ? "" : "The print window couldn’t open. Allow pop-ups to print.");
    }}><Printer size={15} /> {failed ? "Print or save PDF" : "Print"}</button>}
  </>;
}
