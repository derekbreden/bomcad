import type { Content } from "pdfmake/interfaces";
import { pdfDocument } from "../pdf";
import { labelPages, type LabelSheet } from "./labels";

/** A Letter-size PDF of mailing labels laid out for the sheet, starting at label `start` (from 0). */
export async function labelsPdf(labels: string[][], sheet: LabelSheet, start: number): Promise<Blob> {
  const content: Content[] = labelPages(labels, sheet, start).flatMap((page, i) => [
    { text: "", ...(i ? { pageBreak: "before" as const } : {}) },
    ...page.map(({ lines, x, y, width, size }): Content => ({
      columns: [{ width, text: lines.join("\n"), fontSize: size, lineHeight: 1 }],
      absolutePosition: { x, y },
    })),
  ]);
  const pdf = await pdfDocument({
    pageSize: "LETTER", pageMargins: 0, displayTitle: true,
    info: { title: "Mailing labels" },
    defaultStyle: { color: "#000000" },
    content,
  });
  const doc = await pdf.getStream() as unknown as { _root: { data: { ViewerPreferences: { data: Record<string, unknown> } } } };
  // Viewers that honour PrintScaling print the sheet at actual size, which keeps each label on its label.
  doc._root.data.ViewerPreferences.data.PrintScaling = "None";
  return pdf.getBlob();
}
