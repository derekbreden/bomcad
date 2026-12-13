import "../../viewer/bomcad-viewer.js";
import { createPortE2eeFetch } from "./e2ee-fetch.js";

function extractDownloadFilename(response, fallback) {
  const disp = response.headers.get("content-disposition") || "";
  const utf8Match = /filename\*\s*=\s*UTF-8''([^;\r\n]+)/i.exec(disp);
  if (utf8Match) {
    try {
      return decodeURIComponent(utf8Match[1]).replace(/[/\\]/g, "_");
    } catch {
      // Fall through to plain filename match.
    }
  }
  const plainMatch = /filename\s*=\s*"?([^";\r\n]+)"?/i.exec(disp);
  if (plainMatch) {
    return plainMatch[1].replace(/[/\\]/g, "_");
  }
  return fallback;
}

// The frame has an opaque origin and no network or storage privileges. The
// parent gives this instance one private MessagePort after loading the static bundle.
window.addEventListener(
  "message",
  async (event) => {
    if (event.source !== parent || !event.ports[0]) return;
    const port = event.ports[0];
    const { area, tenant, projectName, hostName, theme, scope } = event.data || {};
    const resolvedScope = scope || {};

    const showToast = (message, tone = "") => {
      const note = document.createElement("div");
      note.className = tone ? `toast toast-${tone}` : "toast";
      note.textContent = message;
      document.getElementById("toast-region")?.append(note);
      setTimeout(() => note.remove(), 4000);
    };

    window.fetch = createPortE2eeFetch(port, {
      allowLegacyApi: true,
      healthHandler: (path) => {
        if (path === "/api/health" || path === "/api/v2/health") {
          return Response.json({
            ok: true,
            data: {
              workspace_name: projectName || hostName || "Paired Host",
              companies: resolvedScope.available_companies ?? resolvedScope.companies ?? [],
              tenants: resolvedScope.tenants ?? [],
              status: "ok",
            },
          });
        }
        return null;
      },
    });

    const back = () => port.postMessage({ back: true });

    const toolbar = document.querySelector(".toolbar");
    if (toolbar) {
      const close = document.createElement("button");
      close.className = "chrome-button";
      close.textContent = "Done";
      close.setAttribute("aria-label", "Return to Paired Host Shell");
      close.onclick = back;
      toolbar.append(close);
    }

    // All local page links stay in this frame. Server download URLs (PDFs, CPA `.zip`,
    // receipts) stream as binary Uint8Arrays over the E2EE port and never hit the public origin.
    document.addEventListener(
      "click",
      async (clickEvent) => {
        const link = clickEvent.target.closest("a[href]");
        if (!link) return;
        const href = link.getAttribute("href");
        if (!href || href.startsWith("#") || href.startsWith("blob:")) return;
        clickEvent.preventDefault();
        clickEvent.stopPropagation();

        const isDownloadableApi =
          /^\/api\/v2\/tenants\/[^/]+\/(?:exports\/accountant\/download|docs\/|backup)/.test(href) ||
          /^\/api\/(?:books\/invoice\/[^/]+\/pdf|docs\/pdf\/)/.test(href);
        if (isDownloadableApi) {
          try {
            const response = await fetch(href);
            if (response.ok) {
              const ct = response.headers.get("content-type") || "application/octet-stream";
              const fallbackName = ct.includes("zip")
                ? "Bomcad-CPA-Export.zip"
                : ct.includes("pdf")
                  ? "Bomcad.pdf"
                  : "Bomcad-file.bin";
              const url = URL.createObjectURL(await response.blob());
              const download = document.createElement("a");
              download.href = url;
              download.download = extractDownloadFilename(response, fallbackName);
              download.click();
              setTimeout(() => URL.revokeObjectURL(url), 60_000);
              return;
            }
          } catch {
            // Show the unavailable message below.
          }
        }
        showToast("The paired host has not shared this file.");
      },
      true,
    );

    window.bomcadPaired = {
      scope: resolvedScope,
      tenant: tenant || resolvedScope.activeTenant || resolvedScope.tenants?.[0]?.slug || null,
      theme: theme === "dark" ? "dark" : "light",
      back,
      hash: area === "books" ? "#books" : "#overview",
    };

    const openEng = document.getElementById("open-engineering");
    if (openEng) {
      openEng.addEventListener("click", (e) => {
        e.preventDefault();
        back();
      });
    }
    for (const name of ["operations", "books"]) {
      const btn = document.getElementById(`open-${name}`);
      if (btn) btn.hidden = !resolvedScope[name];
    }
    const accessMenu = document.getElementById("access-menu");
    if (accessMenu) accessMenu.hidden = true;
    const activityPanel = document.querySelector(".activity-panel");
    if (activityPanel) activityPanel.hidden = true;

    await import("../../erp/app.js");
  },
  { once: true },
);
