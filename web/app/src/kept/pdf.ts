import type { Content, Margins, TDocumentDefinitions } from "pdfmake/interfaces";
import workerUrl from "pdfjs-dist/legacy/build/pdf.worker.min.mjs?url";
import { carriesWork, readWorkLink } from "./link";
import { codeWords, modulePoints } from "./paper";
import { qrCode, qrSvg } from "./qr";
import { readWork, workFile, workLimit, type KeptWork, type WorkKind } from "./work";

/**
 * PDFs that carry their own record. Each page prints the code and its link in the footer, and
 * the record is attached whole, so dropping the PDF back in brings the work back with its
 * history. A PDF that lost its attachment still opens from the link on its pages.
 */

const muted = "#3c4d5e";

function base64(text: string) {
  const bytes = new TextEncoder().encode(text);
  let binary = "";
  for (let i = 0; i < bytes.length; i += 0x8000) binary += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  return btoa(binary);
}

/**
 * The definition with the record attached and, given a link, the code, its words and the link on
 * every page. Work that mustn't travel in an address, such as bank rows, is attached alone.
 */
export function carryWork<Fields>(
  definition: Omit<TDocumentDefinitions, "pageMargins"> & { pageMargins: [number, number, number, number] },
  kind: WorkKind<Fields>,
  work: KeptWork<Fields>,
  link?: string,
): TDocumentDefinitions {
  const name = work.id + ".bomcad.json";
  const files = {
    ...definition.files,
    [name]: { src: "data:application/json;base64," + base64(workFile(work)), name, description: `Editable ${kind.noun} ${work.id}` },
  };
  const code = link && qrCode(link);
  if (!link || !code) return { ...definition, files };
  const [left, top, right, bottom] = definition.pageMargins;
  const side = (code.size + 8) * modulePoints;
  const words = codeWords(kind.noun, link);
  const svg = qrSvg(code);
  const footer = (): Content => ({
    columns: [
      { stack: [
        { text: words.title, link, fontSize: 9 },
        { text: words.address, link, fontSize: 8, color: muted, margin: [0, 2, 0, 0] },
      ], width: "*", margin: [0, side / 2 - 11, 0, 0] },
      { svg, width: side, link },
    ],
    margin: [left, 12, right - 4 * modulePoints, 0],
  });
  const margins: Margins = [left, top, right, Math.max(bottom, side + 48)];
  return { ...definition, files, pageMargins: margins, footer };
}

/** The reader's build that also runs on phones a few years old. */
async function pdfReader() {
  const pdfjs = await import("pdfjs-dist/legacy/build/pdf.mjs");
  pdfjs.GlobalWorkerOptions.workerSrc ||= workerUrl;
  return pdfjs;
}

/** The record a PDF carries, from its attachment or else the link on its pages. */
export async function readWorkPdf<Fields>(bytes: Uint8Array, kinds: readonly WorkKind<Fields>[]) {
  const pdfjs = await pdfReader();
  const loading = pdfjs.getDocument({ data: bytes.slice() });
  try {
    const pdf = await loading.promise;
    for (const [id, attachment] of await pdf.getAttachments() ?? []) {
      const content = attachment.content ?? await pdf.getAttachmentContent(id);
      if (!content || content.length > workLimit) continue;
      try {
        const work = readWork(JSON.parse(new TextDecoder().decode(content)), kinds);
        if (work) return work;
      } catch {
        // Another attachment: keep looking.
      }
    }
    for (let number = 1; number <= pdf.numPages; number++) {
      const page = await pdf.getPage(number);
      for (const annotation of await page.getAnnotations() as { url?: string }[]) {
        if (!annotation.url || !carriesWork(annotation.url)) continue;
        const work = await readWorkLink(annotation.url, kinds);
        if (work) return work;
      }
    }
    return undefined;
  } finally {
    await loading.destroy();
  }
}
