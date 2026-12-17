import regularFont from "../../../../crates/docs-pdf/fonts/LiberationSans-Regular.ttf?inline";
import boldFont from "../../../../crates/docs-pdf/fonts/LiberationSans-Bold.ttf?inline";
import type { TDocumentDefinitions } from "pdfmake/interfaces";

/** A PDF set in Liberation Sans, the face Bomcad prints every document in. */
export async function pdfDocument(definition: TDocumentDefinitions) {
  const { default: pdfMake } = await import("pdfmake/build/pdfmake");
  pdfMake.addVirtualFileSystem({
    "LiberationSans-Regular.ttf": regularFont.split(",", 2)[1],
    "LiberationSans-Bold.ttf": boldFont.split(",", 2)[1],
  });
  pdfMake.addFonts({ LiberationSans: {
    normal: "LiberationSans-Regular.ttf", bold: "LiberationSans-Bold.ttf",
    italics: "LiberationSans-Regular.ttf", bolditalics: "LiberationSans-Bold.ttf",
  } });
  return pdfMake.createPdf({ ...definition, defaultStyle: { font: "LiberationSans", ...definition.defaultStyle } });
}
