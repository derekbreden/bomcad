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

type PageDefinition = Omit<TDocumentDefinitions, "pageMargins"> & { pageMargins: [number, number, number, number] };

/**
 * One record a PDF carries: what kind it is, the record, and the link its code opens. Work that
 * mustn't travel in an address, such as bank rows, has no link and is attached alone.
 */
export interface CarriedWork<Fields> {
  kind: WorkKind<Fields>;
  work: KeptWork<Fields>;
  link?: string;
}

/** The definition with the record attached and, given a link, the code, its words and the link on every page. */
export function carryWork<Fields>(definition: PageDefinition, kind: WorkKind<Fields>, work: KeptWork<Fields>, link?: string) {
  return carryWorks(definition, [{ kind, work, link }], () => 0);
}

/**
 * The definition with every record attached, each page printing the code, words and link of the
 * record `carriedOn` names for that page (counted from 1), such as each estimate in a PDF of several.
 */
export function carryWorks<Fields>(
  definition: PageDefinition,
  carried: CarriedWork<Fields>[],
  carriedOn: (page: number) => number,
): TDocumentDefinitions {
  const files = { ...definition.files };
  for (const { kind, work } of carried) {
    const name = work.id + ".bomcad.json";
    files[name] = { src: "data:application/json;base64," + base64(workFile(work)), name, description: `Editable ${kind.noun} ${work.id}` };
  }
  const codes = carried.map(({ kind, link }) => {
    const code = link ? qrCode(link) : undefined;
    return link && code ? { link, words: codeWords(kind.noun, link), svg: qrSvg(code), side: (code.size + 8) * modulePoints } : undefined;
  });
  const side = Math.max(0, ...codes.map(code => code ? code.side : 0));
  if (!side) return { ...definition, files };
  const [left, top, right, bottom] = definition.pageMargins;
  const footer = (page: number): Content => {
    const code = codes[carriedOn(page)];
    if (!code) return "";
    const { link, words, svg } = code;
    return {
      columns: [
        { stack: [
          { text: words.title, link, fontSize: 9 },
          { text: words.address, link, fontSize: 8, color: muted, margin: [0, 2, 0, 0] },
        ], width: "*", margin: [0, code.side / 2 - 11, 0, 0] },
        { svg, width: code.side, link },
      ],
      margin: [left, 12, right - 4 * modulePoints, 0],
    };
  };
  const margins: Margins = [left, top, right, Math.max(bottom, side + 48)];
  return { ...definition, files, pageMargins: margins, footer };
}

/** The reader's build that also runs on phones a few years old. */
async function pdfReader() {
  const pdfjs = await import("pdfjs-dist/legacy/build/pdf.mjs");
  pdfjs.GlobalWorkerOptions.workerSrc ||= workerUrl;
  return pdfjs;
}

/** A batch carries one attachment per job. A job can repeat its link on several pages. */
export async function readWorkPdf<Fields>(bytes: Uint8Array, kinds: readonly WorkKind<Fields>[]) {
  const pdfjs = await pdfReader();
  const loading = pdfjs.getDocument({ data: bytes.slice() });
  try {
    const pdf = await loading.promise;
    const records = new Map<string, KeptWork<Fields>>();
    const add = (work: KeptWork<Fields>) => records.set(work.id + "/" + work.revisions.at(-1)?.revision, work);
    for (const [id, attachment] of await pdf.getAttachments() ?? []) {
      const content = attachment.content ?? await pdf.getAttachmentContent(id);
      if (!content || content.length > workLimit) continue;
      try {
        const work = readWork(JSON.parse(new TextDecoder().decode(content)), kinds);
        if (work) add(work);
      } catch {
        // Another attachment: keep looking.
      }
    }
    if (records.size) return [...records.values()];
    for (let number = 1; number <= pdf.numPages; number++) {
      const page = await pdf.getPage(number);
      for (const annotation of await page.getAnnotations() as { url?: string }[]) {
        if (!annotation.url || !carriesWork(annotation.url)) continue;
        const work = await readWorkLink(annotation.url, kinds);
        if (work) add(work);
      }
    }
    return [...records.values()];
  } finally {
    await loading.destroy();
  }
}
