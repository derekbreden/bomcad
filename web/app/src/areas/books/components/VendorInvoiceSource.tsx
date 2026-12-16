import { useCallback, useEffect, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { Download } from "lucide-react";
import { bomcadApi } from "../../../api/client";
import { DrawerModal } from "../../../components/DrawerModal";
import { fileToBase64, formatMoney, formatShortDate, triggerBlobDownload } from "../../../lib/format";
import { DrawingPage } from "../../engineering/DrawingPage";
import "./vendorInvoiceSource.css";

const documentTypes: Record<string, string> = {
  pdf: "application/pdf",
  png: "image/png",
  jpg: "image/jpeg",
  jpeg: "image/jpeg",
  gif: "image/gif",
  webp: "image/webp",
  bmp: "image/bmp",
  tif: "image/tiff",
  tiff: "image/tiff",
  avif: "image/avif",
  heic: "image/heic",
  heif: "image/heif",
};
const supportedTypes = new Set(Object.values(documentTypes));
const accept = [...supportedTypes, ...Object.keys(documentTypes).map(extension => "." + extension)].join(",");
const booksRequestLimit = 16 * 1024 * 1024;

export async function encodeVendorInvoice(file: File, bill: Record<string, unknown>) {
  const original = { filename: file.name, content_base64: "" };
  const formBytes = new TextEncoder().encode(JSON.stringify({...bill, original_invoice: original})).length;
  if (formBytes + Math.ceil(file.size / 3) * 4 > booksRequestLimit) {
    throw new Error("The invoice file is too large. Choose a smaller PDF or photo.");
  }
  return {...original, content_base64: await fileToBase64(file)};
}

function documentType(file: File) {
  if (supportedTypes.has(file.type)) return file.type;
  const extension = file.name.split(".").at(-1)?.toLowerCase() ?? "";
  return Object.hasOwn(documentTypes, extension) ? documentTypes[extension] : "";
}

function InvoicePdf({url, name}: {url: string; name: string}) {
  const [page, setPage] = useState(1);
  const [pages, setPages] = useState(0);
  const setPageCount = useCallback((_url: string, count: number) => setPages(count), []);
  return (
    <div className="vendor-invoice-document">
      {pages > 1 && (
        <nav className="vendor-invoice-pages" aria-label="Invoice pages">
          <button type="button" className="btn" onClick={() => setPage(page - 1)} disabled={page <= 1}>Previous page</button>
          <span>Page {page} of {pages}</span>
          <button type="button" className="btn" onClick={() => setPage(page + 1)} disabled={page >= pages}>Next page</button>
        </nav>
      )}
      <DrawingPage url={url} name={name} page={page} onPages={setPageCount} zoom={100}/>
    </div>
  );
}

function InvoicePhoto({url, name}: {url: string; name: string}) {
  const [unavailable, setUnavailable] = useState(false);
  return unavailable
    ? <p className="vendor-invoice-message" role="status">Preview unavailable. Open the original file on your device.</p>
    : <img className="vendor-invoice-photo" src={url} alt={name} onError={() => setUnavailable(true)}/>;
}

function InvoicePreview({file}: {file: File}) {
  const [preview, setPreview] = useState<{file: File; url: string}>();
  const mime = documentType(file);
  useEffect(() => {
    if (!mime) return;
    const url = URL.createObjectURL(file.type === mime ? file : new Blob([file], {type: mime}));
    setPreview({file, url});
    return () => URL.revokeObjectURL(url);
  }, [file, mime]);

  if (!mime) {
    return <p className="vendor-invoice-message" role="status">Preview unavailable. Open the original file on your device.</p>;
  }
  if (preview?.file !== file) return null;
  return mime === "application/pdf"
    ? <InvoicePdf key={preview.url} url={preview.url} name={file.name}/>
    : <InvoicePhoto key={preview.url} url={preview.url} name={file.name}/>;
}

export function VendorInvoiceFileField({file, disabled, onChange}: {
  file: File | null;
  disabled: boolean;
  onChange: (file: File | null) => void;
}) {
  const [error, setError] = useState("");
  const chooseText = file ? "Replace invoice file" : "Choose invoice file";
  return (
    <section className="vendor-invoice-source" aria-label="Supplier invoice">
      <div className="vendor-invoice-source-header">
        <strong>{file?.name ?? "Supplier invoice"}</strong>
        <label className="vendor-invoice-choose">
          <span className="btn">{chooseText}</span>
          <input type="file" accept={accept} aria-label={chooseText} disabled={disabled}
            onChange={event => {
              const selected = event.currentTarget.files?.[0];
              event.currentTarget.value = "";
              if (!selected) return;
              if (!selected.size || !documentType(selected)) {
                setError("Choose a PDF or a supported photo of the invoice.");
                return;
              }
              if (Math.ceil(selected.size / 3) * 4 >= booksRequestLimit) {
                setError("The invoice file is too large. Choose a smaller PDF or photo.");
                return;
              }
              setError("");
              onChange(selected);
            }}/>
        </label>
        {file && (
          <button className="btn-link" type="button" disabled={disabled}
            onClick={() => {setError(""); onChange(null);}}>Remove file</button>
        )}
      </div>
      {error && <p className="vendor-invoice-message" role="alert">{error}</p>}
      {file && <InvoicePreview file={file}/>}
    </section>
  );
}

export function VendorInvoiceOriginal({tenant, attachmentId, reference, vendor, dueDate, amount, onClose}: {
  tenant: string;
  attachmentId: string;
  reference: string;
  vendor: string;
  dueDate: string;
  amount: string;
  onClose: () => void;
}) {
  const original = useQuery({
    queryKey: ["books-vendor-invoice-original", tenant, attachmentId],
    retry: false,
    gcTime: 0,
    queryFn: async () => {
      const {meta, content_base64} = await bomcadApi.booksOp<{
        meta: {filename: string; mime_type: string};
        content_base64: string;
      }>(tenant, "books.attachments.read", {attachment_id: attachmentId});
      const bytes = Uint8Array.from(atob(content_base64), char => char.charCodeAt(0));
      return new File([bytes], meta.filename, {type: meta.mime_type});
    },
  });
  const file = original.data;
  return (
    <DrawerModal open onClose={onClose} title="Original invoice" subtitle={vendor} width="xl"
      footer={<>
        <button type="button" className="btn" onClick={onClose}>Close</button>
        {file && <button type="button" className="btn btn-primary" onClick={() => triggerBlobDownload(file, file.name)}>
          <Download size={15}/> Download original
        </button>}
      </>}>
      <dl className="vendor-invoice-details">
        <div><dt>Vendor invoice #</dt><dd>{reference}</dd></div>
        <div><dt>Due date</dt><dd>{formatShortDate(dueDate, true)}</dd></div>
        <div><dt>Invoice total</dt><dd>{formatMoney(amount)}</dd></div>
      </dl>
      {original.isPending ? <p role="status">Opening the original…</p>
        : original.isError ? <p role="alert">Couldn’t open the original.{" "}
          <button type="button" className="btn-link" onClick={() => void original.refetch()}>Try again</button>
        </p>
        : <><p className="cell-muted">{file?.name}</p>{file && <InvoicePreview file={file}/>}</>}
    </DrawerModal>
  );
}
