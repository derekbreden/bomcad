import { readWorkLink } from "./link";
import { readWorkPdf } from "./pdf";
import { readWork, workLimit, type KeptWork, type WorkKind } from "./work";

/**
 * The one way to open kept work: a PDF that carries it, a kept file, or a link, whether it was
 * chosen, dropped or opened from a code.
 */

/** What a file chooser offers for kept work. */
export const workFileTypes = "application/pdf,.pdf,.bomcad.json,application/json";

const isPdf = (bytes: Uint8Array) => new TextDecoder("latin1").decode(bytes.subarray(0, 1024)).includes("%PDF-");

/** Read the choices before saving any of them to the device or a company. */
export async function readWorkChoices<Fields>(input: File | string, kinds: readonly WorkKind<Fields>[]): Promise<KeptWork<Fields>[]> {
  let text: string;
  if (typeof input === "string") text = input.trim();
  else {
    if (input.size > 50 * workLimit) return [];
    const bytes = new Uint8Array(await input.arrayBuffer());
    if (isPdf(bytes)) return readWorkPdf(bytes, kinds);
    if (bytes.length > workLimit) return [];
    text = new TextDecoder().decode(bytes).trim();
  }
  try {
    const work = typeof input === "string" || /^https?:\/\//.test(text)
      ? await readWorkLink(text, kinds)
      : readWork(JSON.parse(text), kinds);
    return work ? [work] : [];
  } catch {
    return [];
  }
}

export async function readWorkInput<Fields>(input: File | string, kinds: readonly WorkKind<Fields>[]) {
  const records = await readWorkChoices(input, kinds);
  return records.length === 1 ? records[0] : undefined;
}
