import { basename } from "node:path";

export function watchStaticLinks(siteOrigin) {
  if (location.origin !== siteOrigin || window !== window.top) return;
  window.navigation?.addEventListener("navigate", event => {
    const link = event.sourceElement?.closest("a[download][href]");
    const url = new URL(event.destination.url);
    if (!event.cancelable || !link || !/^https?:$/.test(url.protocol)) return;
    event.preventDefault();
    void window.saveVisitLink(url.href, link.download);
  });
}

export async function saveStaticDownload(page, url, filename) {
  const name = filename || basename(decodeURIComponent(url.pathname)) || "download";
  const address = await page.evaluate(async url => {
    const response = await fetch(url, { mode: "same-origin", redirect: "error", signal: AbortSignal.timeout(8000) });
    if (!response.ok) throw Error("Staged download unavailable");
    return URL.createObjectURL(await response.blob());
  }, url.href);
  try {
    await Promise.all([
      page.waitForEvent("download", { predicate: file => file.url() === address }),
      page.evaluate(({ address, name }) => {
        const link = document.createElement("a");
        link.href = address;
        link.download = name;
        document.body.append(link);
        link.click();
        link.remove();
      }, { address, name }),
    ]);
  } finally {
    await page.evaluate(address => URL.revokeObjectURL(address), address).catch(() => {});
  }
}
