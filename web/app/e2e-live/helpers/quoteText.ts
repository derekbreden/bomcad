import { readFile } from "node:fs/promises";
import { expect } from "@playwright/test";

export async function quoteText(path: string) {
  const { getDocument } = await import("pdfjs-dist/legacy/build/pdf.mjs");
  const task = getDocument({ data: new Uint8Array(await readFile(path)) });
  try {
    const pdf = await task.promise;
    expect(pdf.numPages).toBe(1);
    const page = await pdf.getPage(1);
    const content = await page.getTextContent();
    return content.items.map(item => "str" in item ? item.str : "").join(" ").replace(/\s+/g, " ");
  } finally {
    await task.destroy();
  }
}
