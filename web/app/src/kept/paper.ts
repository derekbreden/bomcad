import { escapeHtml } from "../lib/printDocument";
import { qrCode, qrSvg } from "./qr";

/** What kept work prints with its code, on screen, in a printout and in a PDF. */
export function codeWords(noun: string, link: string) {
  const url = new URL(link);
  return { title: `Scan to open this ${noun}`, address: url.host + url.pathname.replace(/\/$/, "") };
}

/** Points per module on paper, about a third of a millimetre, small enough for a footer and large enough to scan. */
export const modulePoints = 0.95;

/** CSS pixels for a code with its quiet zone, at the size its PDF prints it. */
const printedCodePixels = (modules: number) => Math.round((modules + 8) * modulePoints * 4 / 3);

/** The code, its words and its link for an HTML page, styled by kept.css. */
export function workCodeHtml(noun: string, link: string) {
  const code = qrCode(link);
  if (!code) return "";
  const words = codeWords(noun, link);
  return `<a class="work-code" href="${escapeHtml(link)}"><span>${escapeHtml(words.title)}<small>${escapeHtml(words.address)}</small></span>` +
    qrSvg(code, printedCodePixels(code.size)) + "</a>";
}
