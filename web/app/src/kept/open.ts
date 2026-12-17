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

/** The record a file or a link carries, or undefined when it carries none of these kinds. */
export async function readWorkInput<Fields>(input: File | string, kinds: readonly WorkKind<Fields>[]): Promise<KeptWork<Fields> | undefined> {
  if (typeof input === "string") return readWorkLink(input.trim(), kinds);
  if (input.size > 50 * workLimit) return;
  const bytes = new Uint8Array(await input.arrayBuffer());
  if (isPdf(bytes)) return readWorkPdf(bytes, kinds);
  if (bytes.length > workLimit) return;
  const text = new TextDecoder().decode(bytes).trim();
  if (/^https?:\/\//.test(text)) return readWorkLink(text, kinds);
  try {
    return readWork(JSON.parse(text), kinds);
  } catch {
    return;
  }
}
