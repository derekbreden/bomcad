import { triggerBlobDownload } from "../lib/format";

interface SaveFilePicker {
  (options: { suggestedName: string; types?: { description: string; accept: Record<string, string[]> }[] }): Promise<{
    createWritable(): Promise<{ write(data: Blob): Promise<void>; close(): Promise<void> }>;
  }>;
}

/**
 * Saves a file where the person chooses when the browser asks them, as an installed app or a
 * desktop browser with a save dialog does, and to Downloads or Files everywhere else. Resolves
 * false when they close the dialog without saving.
 */
export async function saveFile(blob: Blob, name: string) {
  const picker = (window as Window & { showSaveFilePicker?: SaveFilePicker }).showSaveFilePicker;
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
