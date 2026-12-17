import { triggerBlobDownload } from "../lib/format";

interface SaveFilePicker {
  (options: { suggestedName: string; types?: { description: string; accept: Record<string, string[]> }[] }): Promise<{
    createWritable(): Promise<{ write(data: Blob): Promise<void>; close(): Promise<void> }>;
  }>;
}

function runsInstalled() {
  const mode = (query: string) => typeof window.matchMedia === "function" && window.matchMedia(query).matches;
  return mode("(display-mode: standalone)") || mode("(display-mode: window-controls-overlay)") ||
    (navigator as Navigator & { standalone?: boolean }).standalone === true;
}

/**
 * Saves a file where the person chooses when Bomcad runs as an installed app whose browser has a
 * save dialog, and to Downloads or Files from a browser tab, as any page's download does.
 * Resolves false when they close the dialog without saving.
 */
export async function saveFile(blob: Blob, name: string) {
  const picker = runsInstalled()
    ? (window as Window & { showSaveFilePicker?: SaveFilePicker }).showSaveFilePicker
    : undefined;
  if (!picker) {
    triggerBlobDownload(blob, name);
    return true;
  }
  const extension = name.slice(name.lastIndexOf("."));
  try {
    const handle = await picker({
      suggestedName: name,
      types: blob.type ? [{ description: extension.slice(1).toUpperCase(), accept: { [blob.type]: [extension] } }] : undefined,
    });
    const file = await handle.createWritable();
    await file.write(blob);
    await file.close();
    return true;
  } catch (error) {
    if (error instanceof DOMException && error.name === "AbortError") return false;
    triggerBlobDownload(blob, name);
    return true;
  }
}
