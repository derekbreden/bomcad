export function escapeHtml(text: string): string {
  return text
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;");
}

export function printDocument(docHtml: string): boolean {
  if (typeof window === "undefined" || typeof document === "undefined") return false;
  const iframe = document.createElement("iframe");
  try {
    iframe.style.position = "fixed";
    iframe.style.width = "0";
    iframe.style.height = "0";
    iframe.style.border = "0";
    iframe.style.visibility = "hidden";
    document.body.appendChild(iframe);
    const frameDoc = iframe.contentWindow?.document;
    if (frameDoc) {
      frameDoc.open();
      frameDoc.write(docHtml);
      frameDoc.close();
      iframe.contentWindow?.focus();
      iframe.contentWindow?.print();
      window.setTimeout(() => iframe.remove(), 1500);
      return true;
    }
  } catch {
    // Try the same document in a separate print window.
  }
  iframe.remove();

  const win = window.open("", "_blank", "width=1024,height=760");
  if (!win) return false;
  win.document.open();
  win.document.write(docHtml);
  win.document.close();
  win.focus();
  win.print();
  return true;
}
