import Foundation
import BomcadMobileCore

/// Generates origin-verified, main-frame-only JavaScript injected into the connected
/// Bomcad server's `web/app` (and legacy `web/erp`) views so:
/// 1. Native iOS owns the single navigation hierarchy without duplicated topbar/sidebar chrome.
/// 2. 2×2 `Comfortable | Dense × Light | Dark` display settings stay synchronized across native and web.
/// 3. `window.bomcadNative` exposes the identical cross-platform native bridge (`scanBarcode()`,
///    `captureReceiptPhoto()`, `getPlatformInfo()`) as `mobile/android/src/native-bridge.ts`.
enum WebChromeInjection {
    static func bootstrapScript(
        configuredOrigin: ServerOrigin,
        appearance: AppAppearanceMode,
        density: AppDensityMode,
        focused3DViewport: Bool = false
    ) -> String {
        let originJSON = jsStringLiteral(configuredOrigin.displayString)
        let themeModeJSON = jsStringLiteral(appearance.rawValue)
        let densityJSON = jsStringLiteral(density.rawValue)
        let bridgeHandlerJSON = jsStringLiteral(WebBridgeProtocol.handlerName)
        let nativeHandlerJSON = jsStringLiteral(NativeBridgeProtocol.handlerName)
        let bridgeVersionJSON = jsStringLiteral(NativeBridgeProtocol.bridgeVersion)
        let maxBytes = WebNavigationPolicy.maxBlobDownloadBytes

        let extraFocused3DCSS = focused3DViewport ? """
            .eng-header, .eng-info, .eng-panel, .eng-related { display: none !important; }
            .eng-inspect { display: block !important; padding: 0 !important; gap: 0 !important; height: 100dvh !important; }
            .eng-viewport, .eng-model { height: 100dvh !important; min-height: 280px !important; border-radius: 0 !important; border: 0 !important; }
            .eng-model bomcad-viewer { width: 100% !important; height: 100% !important; min-height: 280px !important; }
            #main-stage { padding: 0 !important; }
        """ : ""

        return """
        (function () {
          "use strict";
          const EXPECTED_ORIGIN = \(originJSON);
          if (window.location.origin !== EXPECTED_ORIGIN) {
            return;
          }
          if (window.__bomcadIOSBridgeInstalled) {
            return;
          }
          window.__bomcadIOSBridgeInstalled = true;

          const HANDLER = \(bridgeHandlerJSON);
          const NATIVE_HANDLER = \(nativeHandlerJSON);
          const BRIDGE_VERSION = \(bridgeVersionJSON);
          const MAX_BLOB_BYTES = \(maxBytes);

          document.documentElement.setAttribute("data-native-shell", "ios");
          document.documentElement.dataset.embed = "native";

          function post(payload) {
            try {
              if (window.location.origin !== EXPECTED_ORIGIN) return;
              const h = window.webkit && window.webkit.messageHandlers && window.webkit.messageHandlers[HANDLER];
              if (h && typeof h.postMessage === "function") {
                h.postMessage(payload);
              }
            } catch (_) {}
          }

          // 0. Unified `window.bomcadNative` bridge (exact parity with mobile/android/src/native-bridge.ts).
          const nativePending = new Map();
          let nativeSeq = 0;

          function invokeNative(action, options) {
            return new Promise(function (resolve, reject) {
              if (window.location.origin !== EXPECTED_ORIGIN) {
                reject(Object.assign(new Error("Origin mismatch for bomcadNative."), { code: "ORIGIN_MISMATCH" }));
                return;
              }
              const h = window.webkit && window.webkit.messageHandlers && window.webkit.messageHandlers[NATIVE_HANDLER];
              if (!h || typeof h.postMessage !== "function") {
                reject(Object.assign(new Error("Native bridge handler unavailable."), { code: "BRIDGE_UNAVAILABLE" }));
                return;
              }
              const id = "bn-ios-" + (++nativeSeq) + "-" + Date.now();
              nativePending.set(id, { resolve: resolve, reject: reject });
              try {
                h.postMessage({ id: id, action: action, options: options || {} });
              } catch (err) {
                nativePending.delete(id);
                reject(Object.assign(new Error(String(err || "Failed to post native bridge request.")), { code: "POST_FAILED" }));
              }
            });
          }

          window.__bomcadNativeResolve = function (id, payload) {
            const entry = nativePending.get(id);
            if (!entry) return;
            nativePending.delete(id);
            entry.resolve(payload);
          };

          window.__bomcadNativeReject = function (id, code, message) {
            const entry = nativePending.get(id);
            if (!entry) return;
            nativePending.delete(id);
            const err = new Error(message || "Native bridge error");
            err.code = code || "NATIVE_ERROR";
            entry.reject(err);
          };

          const bomcadNative = Object.freeze({
            platform: "ios",
            bridgeVersion: BRIDGE_VERSION,
            getPlatformInfo: function () {
              return invokeNative("getPlatformInfo", {});
            },
            scanBarcode: function (options) {
              return invokeNative("scanBarcode", options || {});
            },
            captureReceiptPhoto: function (options) {
              return invokeNative("captureReceiptPhoto", options || {});
            }
          });
          try {
            Object.defineProperty(window, "bomcadNative", {
              value: bomcadNative,
              writable: false,
              configurable: false,
              enumerable: true
            });
          } catch (_) {
            window.bomcadNative = bomcadNative;
          }
          try {
            window.dispatchEvent(new CustomEvent("bomcad:native-ready", {
              detail: { platform: "ios", bridgeVersion: BRIDGE_VERSION }
            }));
          } catch (_) {}

          // 1. Single-hierarchy CSS: hide duplicated web/app (.topbar, .sidebar) and legacy web/erp chrome.
          const styleText = `
            :root[data-embed="native"] {
              --topbar-height: 0px !important;
              --sidebar-width: 0px !important;
            }
            :root[data-embed="native"] .topbar,
            :root[data-embed="native"] .sidebar { display: none !important; }
            :root[data-embed="native"] .app-shell {
              grid-template-rows: minmax(0, 1fr) !important;
              grid-template-columns: minmax(0, 1fr) var(--inspector-width) !important;
              height: 100dvh !important;
              min-height: 100dvh !important;
              width: 100% !important;
            }
            :root[data-embed="native"] .app-shell.inspector-closed {
              grid-template-columns: minmax(0, 1fr) !important;
            }
            @media (max-width: 1023px) {
              :root[data-embed="native"] .app-shell {
                grid-template-columns: minmax(0, 1fr) !important;
              }
              :root[data-embed="native"] .inspector {
                top: 0 !important;
              }
            }
            :root[data-embed="native"] .main-pane {
              width: 100% !important;
              max-width: 100% !important;
              padding-bottom: max(24px, env(safe-area-inset-bottom)) !important;
            }
            .erp-shell > header.topbar { display: none !important; }
            #sidebar, #nav-scrim { display: none !important; }
            .workbench-body { height: 100dvh !important; min-height: 100dvh !important; flex: 1 1 auto !important; }
            #main-stage {
              width: 100% !important;
              max-width: 100% !important;
              flex: 1 1 auto !important;
              padding-top: 12px !important;
              padding-bottom: max(24px, env(safe-area-inset-bottom)) !important;
            }
            \(extraFocused3DCSS)
          `;

          function ensureStyle() {
            document.documentElement.dataset.embed = "native";
            if (document.getElementById("bomcad-ios-shell-style")) return;
            const style = document.createElement("style");
            style.id = "bomcad-ios-shell-style";
            style.textContent = styleText;
            (document.head || document.documentElement).appendChild(style);
          }
          ensureStyle();
          if (document.readyState === "loading") {
            document.addEventListener("DOMContentLoaded", ensureStyle, { once: true });
          }

          // 2. 2x2 Display synchronization (`Comfortable | Dense` x `Light | Dark` + System)
          //    aligned with both unified `web/app` (`data-theme`, `data-density`) and legacy `web/erp`.
          function applyDisplay(mode, density) {
            try {
              const root = document.documentElement;
              const nextDensity = density === "dense" ? "dense" : "comfortable";
              root.setAttribute("data-density", nextDensity);
              localStorage.setItem("bomcad.density", nextDensity);
              localStorage.setItem("bomcad.erp.density", nextDensity);

              const nextMode = (mode === "light" || mode === "dark" || mode === "system") ? mode : "system";
              const dark = nextMode === "dark" || (nextMode === "system" && window.matchMedia && window.matchMedia("(prefers-color-scheme: dark)").matches);
              const resolvedTheme = dark ? "dark" : "light";
              root.setAttribute("data-theme-mode", nextMode);
              root.setAttribute("data-theme", resolvedTheme);
              root.style.colorScheme = resolvedTheme;
              localStorage.setItem("bomcad.theme", resolvedTheme);
              localStorage.setItem("bomcad.appearance", nextMode);
              localStorage.setItem("bomcad.erp.themeMode", nextMode);
              localStorage.setItem("bomcad.erp.theme", resolvedTheme);

              window.dispatchEvent(new CustomEvent("bomcad:display", {
                detail: { theme: resolvedTheme, appearance: nextMode, density: nextDensity }
              }));
              window.dispatchEvent(new CustomEvent("bomcad:display-change", {
                detail: { theme: resolvedTheme, appearance: nextMode, density: nextDensity }
              }));
            } catch (_) {}
          }
          applyDisplay(\(themeModeJSON), \(densityJSON));

          // 3. Route & context observation with race-free queued sync for Books company vault
          //    and Operations entity filter (survives async mounts).
          let pendingBooksVault = null;
          let pendingEntityFilter = null;
          let lastHash = "";
          let lastVault = "";
          let lastEntity = "";

          function isBooksHash(hash) {
            const h = String(hash || window.location.hash || "");
            return h === "#books" || h.startsWith("#books/") || h.startsWith("#books?");
          }

          function isOperationsHash(hash) {
            const h = String(hash || window.location.hash || "");
            return !h || (!h.startsWith("#engineering") && !isBooksHash(h));
          }

          function applyPendingBooksVault() {
            if (typeof pendingBooksVault !== "string" || !pendingBooksVault) return false;
            const target = pendingBooksVault;
            if (document.querySelector(".app-shell")) {
              try {
                localStorage.setItem("bomcad.tenant", target);
              } catch (_) {}
              const scopeSel = document.querySelector(".scope-select");
              if (scopeSel) {
                const hasOpt = Array.from(scopeSel.options || []).some(function (o) { return o.value === target; });
                if (hasOpt && scopeSel.value !== target) {
                  scopeSel.value = target;
                  scopeSel.dispatchEvent(new Event("change", { bubbles: true }));
                }
              }
              window.dispatchEvent(new CustomEvent("bomcad:route", {
                detail: { tenant: target }
              }));
              pendingBooksVault = null;
              lastVault = target;
              return true;
            }
            const sel = document.getElementById("books-vault-select") || document.getElementById("books-choose-company");
            if (sel) {
              const hasOption = Array.from(sel.options || []).some(function (o) { return o.value === target; });
              if (!hasOption) return false;
              pendingBooksVault = null;
              if (sel.value !== target) {
                sel.value = target;
                lastVault = target;
                sel.dispatchEvent(new Event("change", { bubbles: true }));
              } else {
                lastVault = target;
              }
              return true;
            }
            const staticEl = document.querySelector(".books-company-static[data-vault]");
            if (staticEl) {
              const currentStatic = (staticEl.getAttribute("data-vault") || "").trim();
              if (currentStatic && currentStatic === target) {
                pendingBooksVault = null;
                lastVault = currentStatic;
                return true;
              }
            }
            return false;
          }

          function applyPendingEntityFilter() {
            if (pendingEntityFilter === null) return false;
            const sel = document.getElementById("entity-select");
            if (!sel) return false;
            const target = pendingEntityFilter;
            if (target !== "") {
              const hasOption = Array.from(sel.options || []).some(function (o) { return o.value === target; });
              if (!hasOption) return false;
            }
            pendingEntityFilter = null;
            if (sel.value !== target) {
              sel.value = target;
              lastEntity = target;
              sel.dispatchEvent(new Event("change", { bubbles: true }));
            } else {
              lastEntity = target;
            }
            return true;
          }

          function syncObservedSelects() {
            applyPendingBooksVault();
            applyPendingEntityFilter();

            if (pendingBooksVault === null) {
              const scopeSel = document.querySelector(".scope-select");
              const booksSel = scopeSel || document.getElementById("books-vault-select") || document.getElementById("books-choose-company");
              if (booksSel && booksSel.value && booksSel.value !== lastVault) {
                lastVault = booksSel.value;
                const opt = booksSel.selectedOptions && booksSel.selectedOptions[0];
                post({
                  type: "booksVaultChanged",
                  vault: lastVault,
                  company: opt ? opt.textContent : ""
                });
              } else if (!booksSel && document.querySelector(".app-shell")) {
                let storedTenant = "";
                try {
                  storedTenant = (localStorage.getItem("bomcad.tenant") || "").trim();
                } catch (_) {}
                if (storedTenant && storedTenant !== lastVault) {
                  lastVault = storedTenant;
                  post({
                    type: "booksVaultChanged",
                    vault: lastVault,
                    company: ""
                  });
                }
              } else if (!booksSel) {
                const staticEl = document.querySelector(".books-company-static[data-vault]");
                const staticVault = staticEl ? (staticEl.getAttribute("data-vault") || "").trim() : "";
                if (staticVault && staticVault !== lastVault) {
                  lastVault = staticVault;
                  const nameEl = staticEl.querySelector(".source-name");
                  post({
                    type: "booksVaultChanged",
                    vault: lastVault,
                    company: nameEl ? (nameEl.textContent || "").trim() : ""
                  });
                }
              }
            }

            if (pendingEntityFilter === null) {
              const entitySel = document.getElementById("entity-select");
              if (entitySel && entitySel.value !== lastEntity) {
                lastEntity = entitySel.value || "";
                post({ type: "entityFilterChanged", entity: lastEntity });
              }
            }
          }

          function emitRoute() {
            const hash = window.location.hash || "#overview";
            const changed = hash !== lastHash;
            if (changed) {
              lastHash = hash;
              post({ type: "routeChanged", hash: hash, title: document.title || "" });
            }
            if (isBooksHash(hash)) {
              applyPendingBooksVault();
            } else if (isOperationsHash(hash)) {
              applyPendingEntityFilter();
            }
            if (changed) {
              syncObservedSelects();
            }
          }

          window.__bomcadIOS = {
            applyDisplay: applyDisplay,
            navigateHash: function (targetHash) {
              if (typeof targetHash !== "string" || !targetHash) return;
              const normalized = targetHash.startsWith("#") ? targetHash : ("#" + targetHash);
              if (window.location.hash !== normalized) {
                window.location.hash = normalized;
              }
              window.dispatchEvent(new CustomEvent("bomcad:route", {
                detail: { route: normalized.slice(1) }
              }));
              if (isBooksHash(normalized)) {
                applyPendingBooksVault();
              } else if (isOperationsHash(normalized)) {
                applyPendingEntityFilter();
              }
              syncObservedSelects();
            },
            selectBooksVault: function (slug) {
              if (typeof slug !== "string" || !slug) {
                pendingBooksVault = null;
                return false;
              }
              pendingBooksVault = slug;
              return applyPendingBooksVault();
            },
            selectEntityFilter: function (code) {
              pendingEntityFilter = typeof code === "string" ? code : "";
              return applyPendingEntityFilter();
            },
            pendingBooksVault: function () {
              return pendingBooksVault;
            },
            pendingEntityFilter: function () {
              return pendingEntityFilter;
            },
            refreshActiveView: function () {
              const btn = document.getElementById("refresh-btn");
              if (btn) btn.click();
            }
          };

          const origPushState = history.pushState.bind(history);
          history.pushState = function () {
            const res = origPushState.apply(history, arguments);
            emitRoute();
            return res;
          };
          const origReplaceState = history.replaceState.bind(history);
          history.replaceState = function () {
            const res = origReplaceState.apply(history, arguments);
            emitRoute();
            return res;
          };
          window.addEventListener("hashchange", emitRoute);
          window.addEventListener("popstate", emitRoute);

          document.addEventListener("change", function (ev) {
            if (!ev.target) return;
            const isScopeSelect = Boolean(ev.target.classList && ev.target.classList.contains("scope-select"));
            if (isScopeSelect || ev.target.id === "books-vault-select" || ev.target.id === "books-choose-company") {
              if (ev.isTrusted) {
                pendingBooksVault = null;
              }
              syncObservedSelects();
            } else if (ev.target.id === "entity-select") {
              if (ev.isTrusted) {
                pendingEntityFilter = null;
              }
              syncObservedSelects();
            }
          }, true);

          const observer = new MutationObserver(function () {
            ensureStyle();
            syncObservedSelects();
          });
          function onReady() {
            observer.observe(document.documentElement, { childList: true, subtree: true });
            emitRoute();
            syncObservedSelects();
            post({ type: "bridgeReady", hash: window.location.hash || "#overview", title: document.title || "" });
          }
          if (document.readyState === "loading") {
            window.addEventListener("DOMContentLoaded", onReady, { once: true });
          } else {
            onReady();
          }

          // 4. Safe Blob download bridge for client-generated exports (`URL.createObjectURL` + `<a download>`).
          const trackedBlobs = new Map();
          const origCreateObjectURL = URL.createObjectURL.bind(URL);
          const origRevokeObjectURL = URL.revokeObjectURL.bind(URL);

          URL.createObjectURL = function (obj) {
            const created = origCreateObjectURL(obj);
            if (obj instanceof Blob) {
              trackedBlobs.set(created, obj);
            }
            return created;
          };
          URL.revokeObjectURL = function (url) {
            setTimeout(function () { trackedBlobs.delete(url); }, 1500);
            return origRevokeObjectURL(url);
          };

          function bridgeBlob(blob, filename) {
            if (blob.size > MAX_BLOB_BYTES) {
              post({ type: "blobDownloadRejected", reason: "Exported file exceeds the 25 MB in-app transfer limit." });
              return;
            }
            const reader = new FileReader();
            reader.onload = function () {
              const result = String(reader.result || "");
              const comma = result.indexOf(",");
              const base64 = comma >= 0 ? result.slice(comma + 1) : "";
              post({
                type: "blobDownload",
                filename: filename || "bomcad-export",
                mimeType: blob.type || "application/octet-stream",
                base64: base64
              });
            };
            reader.onerror = function () {
              post({ type: "blobDownloadRejected", reason: "Could not read exported Blob data." });
            };
            reader.readAsDataURL(blob);
          }

          function handleBlobAnchor(anchor) {
            const href = anchor.getAttribute("href") || "";
            if (!href.startsWith("blob:")) return false;
            const filename = anchor.getAttribute("download") || "bomcad-export";
            const tracked = trackedBlobs.get(href);
            if (tracked) {
              bridgeBlob(tracked, filename);
              return true;
            }
            fetch(href)
              .then(function (r) { return r.blob(); })
              .then(function (b) { bridgeBlob(b, filename); })
              .catch(function () {
                post({ type: "blobDownloadRejected", reason: "Could not transfer Blob export." });
              });
            return true;
          }

          const origAnchorClick = HTMLAnchorElement.prototype.click;
          HTMLAnchorElement.prototype.click = function () {
            if (handleBlobAnchor(this)) {
              return;
            }
            return origAnchorClick.apply(this, arguments);
          };

          document.addEventListener("click", function (ev) {
            const target = ev.target && ev.target.closest ? ev.target.closest("a[href]") : null;
            if (!target) return;
            if (handleBlobAnchor(target)) {
              ev.preventDefault();
              ev.stopPropagation();
            }
          }, true);
        })();
        """
    }

    static func navigateHashJS(_ hash: String) -> String {
        "window.__bomcadIOS && window.__bomcadIOS.navigateHash(\(jsStringLiteral(hash)));"
    }

    static func selectBooksVaultJS(_ slug: String) -> String {
        "window.__bomcadIOS && window.__bomcadIOS.selectBooksVault(\(jsStringLiteral(slug)));"
    }

    static func selectEntityFilterJS(_ code: String) -> String {
        "window.__bomcadIOS && window.__bomcadIOS.selectEntityFilter(\(jsStringLiteral(code)));"
    }

    static func applyDisplayJS(appearance: AppAppearanceMode, density: AppDensityMode) -> String {
        "window.__bomcadIOS && window.__bomcadIOS.applyDisplay(\(jsStringLiteral(appearance.rawValue)), \(jsStringLiteral(density.rawValue)));"
    }

    static func nativeResolveJS(requestID: String, jsonPayload: String) -> String {
        "window.__bomcadNativeResolve && window.__bomcadNativeResolve(\(jsStringLiteral(requestID)), \(jsonPayload));"
    }

    static func nativeRejectJS(requestID: String, code: String, message: String) -> String {
        "window.__bomcadNativeReject && window.__bomcadNativeReject(\(jsStringLiteral(requestID)), \(jsStringLiteral(code)), \(jsStringLiteral(message)));"
    }

    static func jsStringLiteral(_ value: String) -> String {
        guard let data = try? JSONSerialization.data(withJSONObject: [value], options: []),
              let arrayStr = String(data: data, encoding: .utf8),
              arrayStr.count >= 2
        else {
            return "\"\""
        }
        return String(arrayStr.dropFirst().dropLast())
    }
}
