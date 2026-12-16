export function escapeHtml(text: string): string {
  return text
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;");
}

export function printDocument(docHtml: string, title?: string): boolean {
  if (typeof window === "undefined" || typeof document === "undefined") return false;
  const iframe = document.createElement("iframe");
  try {
    iframe.style.position = "fixed";
    iframe.style.width = "0";
    iframe.style.height = "0";
    iframe.style.border = "0";
    iframe.style.visibility = "hidden";
    document.body.appendChild(iframe);
    const frame = iframe.contentWindow;
    if (frame) {
      const frameDoc = frame.document;
      frameDoc.open();
      frameDoc.write(docHtml);
      frameDoc.close();
      frame.focus();
      const previousTitle = document.title;
      try {
        // Chrome suggests the containing tab's title when saving a frame as PDF.
        if (title) document.title = title;
        frame.print();
      } finally {
        if (title && document.title === title) document.title = previousTitle;
      }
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
  if (title) win.document.title = title;
  win.focus();
  win.print();
  return true;
}
