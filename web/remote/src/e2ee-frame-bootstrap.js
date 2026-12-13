// Bootstrapper injected into the sandboxed unified `web/app` iframe when hosted
// inside the E2EE paired remote PWA.
//
// Installs the binary-safe E2EE `/api/v2/*` fetch shim over the transferred MessagePort
// BEFORE booting the unified `web/app` bundle, so zero requests ever escape to the
// public relay origin and binary PDFs / CPA `.zip` exports / receipts arrive intact.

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

export function bootstrapUnifiedRemoteFrame(loadWebApp) {
  window.addEventListener(
    "message",
    async (event) => {
      if (event.source !== parent || !event.ports[0]) return;
      const port = event.ports[0];
      const { area, tenant, projectName, hostName, theme, scope } = event.data || {};

      const resolvedTheme = theme === "dark" ? "dark" : "light";
      document.documentElement.dataset.theme = resolvedTheme;
      document.documentElement.dataset.density = "comfortable";
      document.documentElement.style.colorScheme = resolvedTheme;

      window.fetch = createPortE2eeFetch(port, {
        allowLegacyApi: true,
        healthHandler: (path) => {
          if (path === "/api/health" || path === "/api/v2/health") {
            return Response.json({
              ok: true,
              data: {
                status: "ok",
                workspace_name: projectName || hostName || "Paired Host",
                companies: scope?.available_companies ?? scope?.companies ?? [],
                tenants: scope?.tenants ?? [],
              },
            });
          }
          return null;
        },
      });

      const back = () => port.postMessage({ back: true });

      window.bomcadPaired = {
        mode: "e2ee-v2",
        area: area || "operations",
        tenant: tenant || scope?.activeTenant || scope?.tenants?.[0]?.slug || null,
        projectName: projectName || null,
        hostName: hostName || "Host",
        scope: scope || {},
        theme: resolvedTheme,
        back,
      };

      // Set initial hash/route hint for the unified web/app router (area + optional tenant).
      if (area && !location.hash) {
        const targetHash = tenant ? `#/${encodeURIComponent(tenant)}/${area}` : `#${area}`;
        try {
          history.replaceState(null, "", targetHash);
        } catch {
          location.hash = targetHash;
        }
      }

      // Intercept binary download links (PDFs, CPA `.zip` archives, receipts) so they
      // stream over the E2EE channel as raw Uint8Array Blobs without hitting the public origin.
      document.addEventListener(
        "click",
        async (clickEvent) => {
          const link = clickEvent.target?.closest?.("a[href]");
          if (!link) return;
          const href = link.getAttribute("href") || "";
          if (href.startsWith("#") || href.startsWith("blob:")) return;
          clickEvent.preventDefault();
          clickEvent.stopPropagation();

          if (href.startsWith("/api/v2/") || href.startsWith("/api/")) {
            try {
              const response = await fetch(href);
              if (response.ok) {
                const ct = response.headers.get("content-type") || "application/octet-stream";
                const fallbackName = ct.includes("zip")
                  ? "bomcad-export.zip"
                  : ct.includes("pdf")
                    ? "bomcad-document.pdf"
                    : "bomcad-download.bin";
                const blob = await response.blob();
                const url = URL.createObjectURL(blob);
                const dl = document.createElement("a");
                dl.href = url;
                dl.download = extractDownloadFilename(response, fallbackName);
                dl.click();
                setTimeout(() => URL.revokeObjectURL(url), 60_000);
              }
            } catch {
              // Ignore failed downloads inside sandbox.
            }
          }
        },
        true,
      );

      // Provide a subtle floating return button when hosted inside the paired Engineering shell.
      const returnBtn = document.createElement("button");
      returnBtn.type = "button";
      returnBtn.className = "bc-paired-return-btn";
      returnBtn.textContent = "Back";
      returnBtn.setAttribute("aria-label", "Return to Paired Host Shell");
      returnBtn.addEventListener("click", back);
      document.body.appendChild(returnBtn);

      if (typeof loadWebApp === "function") {
        await loadWebApp();
      }
    },
    { once: true },
  );
}
