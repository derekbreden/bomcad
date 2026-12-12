// Bomcad Remote Access — Laptop-Served Mobile/Tablet PWA
// Mounted by docs/remote/boot.mjs via `export function mount(root, tunnel, session)`.

import "../../viewer/bomcad-viewer.js";

import {
  AssetUrlCache,
  cleanParams,
  defaultViewForPart,
  normalizeChecks,
  normalizeParts,
  normalizeProjects,
} from "./api.js";
import { bomcadMark, clear, createToaster, h, icon } from "./dom.js";
import { createBomView } from "./views/bom.js";
import { createChangesView } from "./views/changes.js";
import { createChecksView } from "./views/checks.js";
import { createFitView } from "./views/fit.js";
import { createGuidesView } from "./views/guides.js";
import { createInspector } from "./views/inspector.js";
import { createPartsView } from "./views/parts.js";
import { createPrintView } from "./views/print.js";
import { createStage3D } from "./views/stage3d.js";

const STORAGE_THEME = "bomcad.remote.theme";
const STORAGE_PWA_DISMISSED = "bomcad.remote.pwaDismissed";

const PLACES = [
  { id: "parts", label: "Parts", icon: "grid" },
  { id: "3d", label: "3D Stage", icon: "cube" },
  { id: "print", label: "Print", icon: "layers" },
  { id: "fit", label: "Fit", icon: "fit" },
  { id: "build", label: "BOM & Build", icon: "bom" },
  { id: "check", label: "Checks", icon: "check" },
  { id: "change", label: "Changes", icon: "changes" },
  { id: "guide", label: "Guides", icon: "guide" },
];

function readStorage(key) {
  try {
    return localStorage.getItem(key);
  } catch {
    return null;
  }
}

function writeStorage(key, value) {
  try {
    if (value === null) localStorage.removeItem(key);
    else localStorage.setItem(key, value);
  } catch {
    // Ignore storage failures in private browsing
  }
}

function normalizePlace(viewName) {
  if (!viewName) return "parts";
  if (viewName === "cost" || viewName === "build" || viewName === "bom") return "build";
  if (viewName === "checks" || viewName === "check") return "check";
  if (viewName === "changes" || viewName === "change") return "change";
  if (viewName === "guides" || viewName === "guide") return "guide";
  if (["parts", "3d", "print", "fit"].includes(viewName)) return viewName;
  return "parts";
}

export function mount(root, tunnel, session = {}) {
  clear(root);

  const assets = new AssetUrlCache(tunnel, 150);

  const state = {
    themePref: readStorage(STORAGE_THEME) || "auto", // "auto" | "light" | "dark"
    status: { state: "connected", reason: "" },
    hostName: session.hostName || "Mac",
    projects: [],
    projectHandle: null,
    partsData: { sections: [], all: [], total: 0 },
    checksData: { checks: [], counts: { total: 0, pass: 0, fail: 0, measuring: 0, unmeasured: 0 } },
    currentView: { view: "parts" },
    lastModelPart: null,
    followMac: false,
    macView: null, // { project, view, title }
    sidebarOpen: true,
    inspectorOpen: false,
    inspectorUserOverride: null,
    moreSheetOpen: false,
    devicePopoverOpen: false,
    confirmUnpair: false,
    pwaDismissed: readStorage(STORAGE_PWA_DISMISSED) === "1",
    loadingInitial: true,
  };

  const mediaDark =
    typeof window !== "undefined" && window.matchMedia
      ? window.matchMedia("(prefers-color-scheme: dark)")
      : { matches: false, addEventListener: () => {}, removeEventListener: () => {} };

  function getEffectiveTheme() {
    if (state.themePref === "dark") return "dark";
    if (state.themePref === "light") return "light";
    return mediaDark.matches ? "dark" : "light";
  }

  // Shell DOM container
  const shell = h("div", { class: "bc-shell" });
  root.appendChild(shell);
  const toast = createToaster(shell);

  // Shared context passed into every workspace view
  const ctx = {
    tunnel,
    session,
    assets,
    toast,
    getEffectiveTheme,
    navigate: (viewObj, opts = {}) => navigateTo(viewObj, opts),
    openOnMac: (viewObj) => openOnMac(viewObj),
    onChecksUpdated: (checksData) => {
      state.checksData = checksData;
      renderSidebar();
      renderMobileNav();
    },
    onSolidsChanged: (solids) => {
      inspector.setSolids(solids);
    },
    onClose: () => {
      state.inspectorOpen = false;
      state.inspectorUserOverride = false;
      syncDrawerClasses();
    },
    stage3d: null,
  };

  // Instantiate workspaces
  const stage3d = createStage3D(ctx);
  ctx.stage3d = stage3d;
  const partsView = createPartsView(ctx);
  const printView = createPrintView(ctx);
  const fitView = createFitView(ctx);
  const bomView = createBomView(ctx);
  const checksView = createChecksView(ctx);
  const changesView = createChangesView(ctx);
  const guidesView = createGuidesView(ctx);
  const inspector = createInspector(ctx);

  const viewMap = {
    "3d": stage3d.el,
    parts: partsView.el,
    print: printView.el,
    fit: fitView.el,
    build: bomView.el,
    check: checksView.el,
    change: changesView.el,
    guide: guidesView.el,
  };

  // --- Top Header Bar ---
  const btnSidebarToggle = h(
    "button",
    {
      class: "bc-icon-btn bc-desktop-only",
      type: "button",
      title: "Toggle sidebar",
      "aria-label": "Toggle sidebar",
      onClick: () => {
        state.sidebarOpen = !state.sidebarOpen;
        syncDrawerClasses();
      },
    },
    icon("sidebar", 16),
  );

  const projectSelect = h("select", {
    class: "bc-project-select",
    "aria-label": "Active Mac project",
    onChange: () => {
      const next = projectSelect.value;
      if (next && next !== state.projectHandle) {
        selectProject(next);
      }
    },
  });
  const projectCountPill = h("span", { class: "bc-project-count bc-num" });
  const projectSwitcher = h("div", { class: "bc-project-switcher" }, projectSelect, projectCountPill);

  const followBtn = h(
    "button",
    {
      class: "bc-pill-toggle bc-desktop-only",
      type: "button",
      title: "Automatically follow the active tab on your Mac",
      "aria-pressed": "false",
      onClick: () => toggleFollowMac(),
    },
    h("span", { class: "bc-follow-dot", "aria-hidden": "true" }),
    h("span", null, "Follow Mac"),
  );

  const macNowPill = h("button", {
    class: "bc-mac-now hidden bc-desktop-only",
    type: "button",
    title: "Jump to the view currently open on your Mac",
    onClick: () => {
      if (state.macView) jumpToMacView(state.macView);
    },
  });

  const btnOpenOnMac = h(
    "button",
    {
      class: "bc-btn bc-btn--sm bc-desktop-only",
      type: "button",
      title: "Open current view in Bomcad on your Mac",
      onClick: () => openOnMac(state.currentView),
    },
    icon("mac", 14),
    h("span", { class: "bc-btn-label" }, "Open on Mac"),
  );

  const statusDot = h("span", { class: "bc-conn-dot is-connected", "aria-hidden": "true" });
  const statusText = h("span", { class: "bc-conn-text" }, `Connected · ${state.hostName}`);
  const statusBadge = h(
    "button",
    {
      class: "bc-conn-pill",
      type: "button",
      title: "Connection & device settings",
      onClick: (e) => {
        e.stopPropagation();
        toggleDevicePopover();
      },
    },
    statusDot,
    statusText,
  );

  const themeBtn = h(
    "button",
    {
      class: "bc-icon-btn",
      type: "button",
      title: "Toggle Light / Dark theme",
      "aria-label": "Toggle theme",
      onClick: () => toggleTheme(),
    },
    icon("moon", 16),
  );

  const btnInspectorToggle = h(
    "button",
    {
      class: "bc-icon-btn",
      type: "button",
      title: "Toggle Inspector",
      "aria-label": "Toggle Inspector",
      onClick: () => {
        state.inspectorOpen = !state.inspectorOpen;
        state.inspectorUserOverride = state.inspectorOpen;
        syncDrawerClasses();
      },
    },
    icon("inspector", 16),
  );

  const devicePopover = h("div", {
    class: "bc-glass bc-popover bc-device-popover hidden",
    role: "dialog",
    "aria-label": "Device settings",
    onClick: (e) => e.stopPropagation(),
  });
  const deviceWrap = h("div", { class: "bc-popover-anchor" }, statusBadge, devicePopover);

  const topbar = h(
    "header",
    { class: "bc-topbar" },
    h(
      "div",
      { class: "bc-topbar-left" },
      btnSidebarToggle,
      h(
        "button",
        {
          class: "bc-brand-btn",
          type: "button",
          title: "Bomcad Home",
          onClick: () => navigateTo({ view: "parts" }),
        },
        bomcadMark(22),
      ),
      projectSwitcher,
      macNowPill,
    ),
    h(
      "div",
      { class: "bc-topbar-right" },
      followBtn,
      btnOpenOnMac,
      deviceWrap,
      themeBtn,
      btnInspectorToggle,
    ),
  );

  // Non-intrusive connection status banner (only shown when reconnecting/offline/revoked)
  const connBanner = h("div", { class: "bc-conn-banner hidden", role: "alert" });

  // Dismissible Install PWA prompt bar
  const pwaBanner = h("div", { class: "bc-pwa-banner hidden" });

  // --- Left Collapsible Sidebar (Tablet/Desktop) ---
  const navPlacesEl = h("nav", { class: "bc-nav-places", "aria-label": "Project places" });
  const navPartsEl = h("div", { class: "bc-nav-parts" });
  const sidebar = h("aside", { class: "bc-sidebar" }, navPlacesEl, navPartsEl);

  // --- Center Main Workspace ---
  const emptyProjectsSub = h(
    "p",
    null,
    `Connected securely to ${state.hostName}. As soon as you open a project folder in Bomcad for Mac, it will appear here automatically.`,
  );
  const emptyProjectsEl = h(
    "div",
    { class: "bc-empty-screen hidden" },
    bomcadMark(52),
    h("h1", null, "Open a project in Bomcad on your Mac"),
    emptyProjectsSub,
    h(
      "button",
      {
        class: "bc-btn bc-btn--primary",
        type: "button",
        onClick: () => refreshProjects({ showToast: true }),
      },
      icon("refresh", 15),
      "Check again",
    ),
  );

  const mainStage = h(
    "main",
    { class: "bc-main" },
    emptyProjectsEl,
    stage3d.el,
    partsView.el,
    printView.el,
    fitView.el,
    bomView.el,
    checksView.el,
    changesView.el,
    guidesView.el,
  );

  // Scrim for mobile inspector sheet / more sheet
  const sheetBackdrop = h("div", {
    class: "bc-backdrop hidden",
    onClick: () => {
      state.inspectorOpen = false;
      state.moreSheetOpen = false;
      syncDrawerClasses();
      renderMoreSheet();
    },
  });

  const bodyGrid = h("div", { class: "bc-body" }, sidebar, mainStage, inspector.el, sheetBackdrop);

  // --- Mobile Bottom Tab Bar + More Sheet ---
  const mobileBar = h("nav", { class: "bc-mobile-bar", "aria-label": "Primary navigation" });
  const moreSheet = h("div", {
    class: "bc-glass bc-more-sheet hidden",
    role: "dialog",
    "aria-label": "More workspaces",
  });

  shell.append(topbar, connBanner, pwaBanner, bodyGrid, mobileBar, moreSheet);

  // --- Theme management ---
  function applyTheme() {
    const eff = getEffectiveTheme();
    shell.dataset.theme = eff;
    document.documentElement.dataset.theme = eff;
    stage3d.setTheme(eff);
    clear(themeBtn);
    themeBtn.appendChild(icon(eff === "dark" ? "sun" : "moon", 16));
    themeBtn.title = eff === "dark" ? "Switch to Light appearance" : "Switch to Dark appearance";
  }

  function toggleTheme() {
    const next = getEffectiveTheme() === "dark" ? "light" : "dark";
    state.themePref = next;
    writeStorage(STORAGE_THEME, next);
    applyTheme();
  }

  const onMediaThemeChange = () => {
    if (state.themePref === "auto") applyTheme();
  };
  mediaDark.addEventListener?.("change", onMediaThemeChange);

  // --- Drawers & Popovers ---
  function syncDrawerClasses() {
    shell.classList.toggle("is-sidebar-collapsed", !state.sidebarOpen);
    shell.classList.toggle("is-inspector-open", state.inspectorOpen);
    btnInspectorToggle.classList.toggle("is-active", state.inspectorOpen);
    const isMobile = typeof window !== "undefined" && window.innerWidth < 860;
    const showBackdrop = isMobile && (state.inspectorOpen || state.moreSheetOpen);
    sheetBackdrop.classList.toggle("hidden", !showBackdrop);
  }

  function toggleDevicePopover() {
    state.devicePopoverOpen = !state.devicePopoverOpen;
    state.confirmUnpair = false;
    renderDevicePopover();
  }

  function renderDevicePopover() {
    devicePopover.classList.toggle("hidden", !state.devicePopoverOpen);
    if (!state.devicePopoverOpen) return;
    clear(devicePopover);

    const pwaAction =
      !session.isStandalone && session.canInstallPwa
        ? h(
            "button",
            {
              class: "bc-btn bc-btn--primary bc-btn--full",
              type: "button",
              onClick: async () => {
                const ok = await session.promptInstallPwa?.();
                if (ok) {
                  toast("App install started", "good");
                  state.devicePopoverOpen = false;
                  renderDevicePopover();
                }
              },
            },
            icon("download", 14),
            "Install as App",
          )
        : !session.isStandalone && session.isIOS
          ? h(
              "div",
              { class: "bc-ios-hint" },
              icon("share", 14),
              h("span", null, "Add to Home Screen: tap Share in Safari, then Add to Home Screen."),
            )
          : null;

    const unpairBlock = state.confirmUnpair
      ? h(
          "div",
          { class: "bc-confirm-box" },
          h("p", null, `Forget ${state.hostName}? You will need a fresh pairing link from your Mac to reconnect.`),
          h(
            "div",
            { class: "bc-confirm-actions" },
            h(
              "button",
              {
                class: "bc-btn bc-btn--sm",
                type: "button",
                onClick: () => {
                  state.confirmUnpair = false;
                  renderDevicePopover();
                },
              },
              "Cancel",
            ),
            h(
              "button",
              {
                class: "bc-btn bc-btn--danger bc-btn--sm",
                type: "button",
                onClick: () => {
                  state.devicePopoverOpen = false;
                  tunnel.unpair?.();
                },
              },
              "Forget this Mac",
            ),
          ),
        )
      : h(
          "button",
          {
            class: "bc-btn bc-btn--danger-ghost bc-btn--full",
            type: "button",
            onClick: () => {
              state.confirmUnpair = true;
              renderDevicePopover();
            },
          },
          "Forget this Mac",
        );

    devicePopover.append(
      h(
        "div",
        { class: "bc-popover-head" },
        h("strong", null, state.hostName),
        h("span", { class: `bc-status-badge bc-status-badge--${statusTone()}` }, statusLabel()),
      ),
      h(
        "dl",
        { class: "bc-kv-list bc-kv-list--compact" },
        kvRow("Device", session.label || "Paired device"),
        session.prefix ? kvRow("Key", session.prefix, true) : null,
        session.appVersion ? kvRow("Bomcad", `v${session.appVersion}`, true) : null,
      ),
      pwaAction,
      h(
        "button",
        {
          class: "bc-btn bc-btn--full",
          type: "button",
          onClick: () => {
            tunnel.reconnect?.();
            toast("Reconnecting to Mac…");
            state.devicePopoverOpen = false;
            renderDevicePopover();
          },
        },
        icon("refresh", 14),
        "Reconnect",
      ),
      unpairBlock,
    );
  }

  function kvRow(label, value, mono = false) {
    return h(
      "div",
      { class: "bc-kv-inline" },
      h("dt", { class: "bc-kv-label" }, label),
      h("dd", { class: `bc-kv-val ${mono ? "bc-mono" : ""}` }, value),
    );
  }

  function renderPwaBanner() {
    if (state.pwaDismissed || session.isStandalone || (!session.canInstallPwa && !session.isIOS)) {
      pwaBanner.classList.add("hidden");
      return;
    }
    clear(pwaBanner);
    const copy = session.canInstallPwa
      ? "Install Bomcad Remote for full-screen CAD inspection and instant launch."
      : "For full-screen mode on iPhone/iPad, tap Share ↗ then Add to Home Screen.";
    pwaBanner.append(
      h("div", { class: "bc-pwa-copy" }, icon("sparkles", 15), h("span", null, copy)),
      h(
        "div",
        { class: "bc-pwa-actions" },
        session.canInstallPwa
          ? h(
              "button",
              {
                class: "bc-btn bc-btn--primary bc-btn--sm",
                type: "button",
                onClick: async () => {
                  const accepted = await session.promptInstallPwa?.();
                  if (accepted) {
                    state.pwaDismissed = true;
                    pwaBanner.classList.add("hidden");
                  }
                },
              },
              "Install App",
            )
          : null,
        h(
          "button",
          {
            class: "bc-icon-btn bc-icon-btn--xs",
            type: "button",
            "aria-label": "Dismiss install prompt",
            onClick: () => {
              state.pwaDismissed = true;
              writeStorage(STORAGE_PWA_DISMISSED, "1");
              pwaBanner.classList.add("hidden");
            },
          },
          icon("close", 14),
        ),
      ),
    );
    pwaBanner.classList.remove("hidden");
  }

  // --- Connection Status ---
  function statusTone() {
    const s = state.status.state;
    if (s === "connected") return "good";
    if (s === "reconnecting") return "warn";
    return "bad";
  }

  function statusLabel() {
    const s = state.status.state;
    if (s === "connected") return "Connected";
    if (s === "reconnecting") return "Reconnecting…";
    if (s === "revoked") return "Revoked";
    return "Offline";
  }

  function renderConnectionStatus() {
    const s = state.status.state;
    statusDot.className = `bc-conn-dot is-${s}`;
    statusText.textContent =
      s === "connected" ? `Connected · ${state.hostName}` : statusLabel();
    emptyProjectsSub.textContent = `Connected securely to ${state.hostName}. As soon as you open a project folder in Bomcad for Mac, it will appear here automatically.`;

    if (s === "connected") {
      connBanner.classList.add("hidden");
      clear(connBanner);
    } else {
      clear(connBanner);
      const isRevoked = s === "revoked";
      connBanner.className = `bc-conn-banner is-${s}`;
      connBanner.append(
        h(
          "div",
          { class: "bc-conn-banner-msg" },
          icon("warning", 15),
          h(
            "span",
            null,
            isRevoked
              ? state.status.reason || "Access was revoked on the Mac."
              : s === "reconnecting"
                ? `Reconnecting to ${state.hostName}…`
                : state.status.reason || `${state.hostName} is offline.`,
          ),
        ),
        isRevoked
          ? h(
              "button",
              {
                class: "bc-btn bc-btn--sm",
                type: "button",
                onClick: () => tunnel.unpair?.(),
              },
              "Pair Again",
            )
          : h(
              "button",
              {
                class: "bc-btn bc-btn--sm",
                type: "button",
                onClick: () => tunnel.reconnect?.(),
              },
              "Retry",
            ),
      );
    }
    if (state.devicePopoverOpen) renderDevicePopover();
  }

  // --- Project Switcher & Sidebar ---
  function activeProject() {
    return state.projects.find((p) => p.handle === state.projectHandle) || null;
  }

  function renderProjectSwitcher() {
    clear(projectSelect);
    if (!state.projects.length) {
      projectSelect.appendChild(h("option", { value: "" }, "No open projects"));
      projectSelect.disabled = true;
      projectCountPill.textContent = "0";
      return;
    }
    projectSelect.disabled = false;
    for (const p of state.projects) {
      projectSelect.appendChild(
        h("option", { value: p.handle, selected: p.handle === state.projectHandle }, p.name),
      );
    }
    projectCountPill.textContent = String(state.projects.length);
  }

  function renderSidebar() {
    clear(navPlacesEl);
    clear(navPartsEl);

    const proj = activeProject();
    const activePlace = normalizePlace(state.currentView?.view);
    const failCount = state.checksData.counts.fail || proj?.standing?.fail || 0;
    const totalChecks = state.checksData.counts.total || proj?.standing?.checks || 0;

    const countsByPlace = {
      parts: state.partsData.total || proj?.counts?.parts || 0,
      "3d": state.partsData.all.filter((p) => p.views.includes("3d")).length || proj?.counts?.with_model || 0,
      print: state.partsData.all.filter((p) => p.marks.print || p.views.includes("print")).length || proj?.counts?.with_print || 0,
      fit: proj?.counts?.fits || 0,
      build: 0,
      check: totalChecks,
      change: proj?.counts?.changes || 0,
      guide: proj?.counts?.guides || 0,
    };

    for (const place of PLACES) {
      const isCurrent = activePlace === place.id;
      const count = countsByPlace[place.id] || 0;
      const showFailDot = place.id === "check" && failCount > 0;
      navPlacesEl.appendChild(
        h(
          "button",
          {
            class: `bc-nav-item ${isCurrent ? "is-active" : ""}`,
            type: "button",
            disabled: !proj,
            "aria-current": isCurrent ? "page" : null,
            onClick: () => navigateToPlace(place.id),
          },
          icon(place.icon, 16),
          h("span", { class: "bc-nav-label" }, place.label),
          showFailDot ? h("span", { class: "bc-dot-fail", title: `${failCount} failing` }) : null,
          count > 0 ? h("span", { class: "bc-nav-count bc-num" }, String(count)) : null,
        ),
      );
    }

    // Quick-jump parts list in sidebar
    const modelParts = state.partsData.all.filter((p) => p.views.length > 0);
    if (proj && modelParts.length > 0) {
      navPartsEl.appendChild(
        h("div", { class: "bc-nav-section-head" }, "Quick Jump"),
      );
      const list = h("div", { class: "bc-quick-parts" });
      for (const p of modelParts.slice(0, 28)) {
        const isSelected = state.currentView?.name === p.name && ["3d", "print", "fit"].includes(activePlace);
        list.appendChild(
          h(
            "button",
            {
              class: `bc-quick-part ${isSelected ? "is-active" : ""}`,
              type: "button",
              onClick: () => navigateTo(defaultViewForPart(p), { part: p }),
            },
            h("span", { class: "bc-quick-part-name" }, p.title),
            p.marks.failing ? h("span", { class: "bc-dot-fail" }) : null,
          ),
        );
      }
      navPartsEl.appendChild(list);
    }
  }

  function renderMobileNav() {
    clear(mobileBar);
    const proj = activeProject();
    const activePlace = normalizePlace(state.currentView?.view);
    const failCount = state.checksData.counts.fail || proj?.standing?.fail || 0;

    const tabs = [
      { id: "3d", label: "3D", icon: "cube" },
      { id: "parts", label: "Parts", icon: "grid" },
      { id: "check", label: "Checks", icon: "check", badge: failCount > 0 },
      { id: "build", label: "BOM", icon: "bom" },
      { id: "more", label: "More", icon: "more" },
    ];

    for (const tab of tabs) {
      const isCurrent =
        tab.id === "more"
          ? state.moreSheetOpen || ["print", "fit", "change", "guide"].includes(activePlace)
          : activePlace === tab.id;
      mobileBar.appendChild(
        h(
          "button",
          {
            class: `bc-mob-tab ${isCurrent ? "is-active" : ""}`,
            type: "button",
            disabled: !proj && tab.id !== "more",
            onClick: () => {
              if (tab.id === "more") {
                state.moreSheetOpen = !state.moreSheetOpen;
                if (state.moreSheetOpen) state.inspectorOpen = false;
                renderMoreSheet();
                syncDrawerClasses();
              } else {
                state.moreSheetOpen = false;
                renderMoreSheet();
                navigateToPlace(tab.id);
              }
            },
          },
          h(
            "span",
            { class: "bc-mob-icon-wrap" },
            icon(tab.icon, 20),
            tab.badge ? h("span", { class: "bc-dot-fail bc-dot-fail--corner" }) : null,
          ),
          h("span", { class: "bc-mob-label" }, tab.label),
        ),
      );
    }
  }

  function renderMoreSheet() {
    moreSheet.classList.toggle("hidden", !state.moreSheetOpen);
    if (!state.moreSheetOpen) return;
    clear(moreSheet);

    const activePlace = normalizePlace(state.currentView?.view);
    const items = [
      { id: "print", label: "Print Preview", icon: "layers" },
      { id: "fit", label: "Fit & Clearance", icon: "fit" },
      { id: "change", label: "Changes & Diffs", icon: "changes" },
      { id: "guide", label: "Guides & PDFs", icon: "guide" },
    ];

    moreSheet.append(
      h("div", { class: "bc-sheet-handle" }, h("span", { class: "bc-sheet-pill" })),
      h(
        "div",
        { class: "bc-more-grid" },
        ...items.map((it) =>
          h(
            "button",
            {
              class: `bc-more-tile ${activePlace === it.id ? "is-active" : ""}`,
              type: "button",
              onClick: () => {
                state.moreSheetOpen = false;
                renderMoreSheet();
                syncDrawerClasses();
                navigateToPlace(it.id);
              },
            },
            icon(it.icon, 20),
            h("span", null, it.label),
          ),
        ),
      ),
      h(
        "div",
        { class: "bc-more-actions" },
        h(
          "button",
          {
            class: "bc-btn bc-btn--full",
            type: "button",
            onClick: () => {
              state.moreSheetOpen = false;
              state.inspectorOpen = true;
              renderMoreSheet();
              syncDrawerClasses();
            },
          },
          icon("inspector", 16),
          "Open Inspector",
        ),
        h(
          "button",
          {
            class: `bc-btn bc-btn--full ${state.followMac ? "bc-btn--primary" : ""}`,
            type: "button",
            onClick: () => {
              toggleFollowMac();
              renderMoreSheet();
            },
          },
          icon("mac", 16),
          state.followMac ? "Following Mac (On)" : "Follow Mac Tab",
        ),
        h(
          "button",
          {
            class: "bc-btn bc-btn--full",
            type: "button",
            onClick: () => {
              state.moreSheetOpen = false;
              renderMoreSheet();
              syncDrawerClasses();
              openOnMac(state.currentView);
            },
          },
          icon("external", 16),
          "Open Current View on Mac",
        ),
      ),
    );
  }

  function renderMacNowPill() {
    if (!state.macView?.title) {
      macNowPill.classList.add("hidden");
      return;
    }
    clear(macNowPill);
    macNowPill.append(
      icon("mac", 13),
      h("span", { class: "bc-mac-now-text" }, `On Mac: ${state.macView.title}`),
    );
    macNowPill.classList.remove("hidden");
  }

  function toggleFollowMac() {
    state.followMac = !state.followMac;
    followBtn.classList.toggle("is-active", state.followMac);
    followBtn.setAttribute("aria-pressed", String(state.followMac));
    toast(state.followMac ? "Following active Mac tab" : "Stopped following Mac tab");
    if (state.followMac && state.macView) {
      jumpToMacView(state.macView);
    }
  }

  async function openOnMac(viewObj) {
    if (!state.projectHandle || !viewObj) {
      toast("No active view to open on Mac", "warn");
      return;
    }
    try {
      await tunnel.call("mac.open", { project: state.projectHandle, view: viewObj });
      toast(`Opened on ${state.hostName}`, "good");
    } catch (err) {
      toast(`Could not open on Mac: ${err?.message || err}`, "bad");
    }
  }

  async function jumpToMacView(macInfo) {
    if (!macInfo?.project || !macInfo?.view) return;
    if (macInfo.project !== state.projectHandle) {
      if (state.projects.some((p) => p.handle === macInfo.project)) {
        await selectProject(macInfo.project, { initialView: macInfo.view });
        return;
      }
    }
    await navigateTo(macInfo.view);
  }

  // --- Navigation & Workspace Switching ---
  function showWorkspace(placeId) {
    const hasProject = Boolean(state.projectHandle);
    emptyProjectsEl.classList.toggle("hidden", hasProject || state.loadingInitial);
    for (const [id, el] of Object.entries(viewMap)) {
      el.classList.toggle("hidden", !hasProject || id !== placeId);
    }
  }

  function findPart(name) {
    if (!name) return null;
    return state.partsData.all.find((p) => p.name === name) || null;
  }

  function navigateToPlace(placeId) {
    if (!state.projectHandle) return;
    if (placeId === "3d") {
      const target =
        state.lastModelPart ||
        state.partsData.all.find((p) => p.views.includes("3d")) ||
        null;
      navigateTo(target ? { view: "3d", name: target.name } : { view: "3d" }, { part: target });
      return;
    }
    if (placeId === "print") {
      const printable = state.partsData.all.find((p) => p.marks.print || p.views.includes("print"));
      navigateTo(printable ? { view: "print", name: printable.name } : { view: "print" });
      return;
    }
    if (placeId === "fit") {
      navigateTo({ view: "fit" });
      return;
    }
    navigateTo({ view: placeId });
  }

  async function navigateTo(viewObj, { part = null, force = false } = {}) {
    if (!state.projectHandle) {
      showWorkspace("parts");
      return;
    }
    const placeId = normalizePlace(viewObj?.view);
    const normalizedView = { ...viewObj, view: viewObj?.view || placeId };
    state.currentView = normalizedView;

    const resolvedPart = part || (normalizedView.name ? findPart(normalizedView.name) : null);
    if (resolvedPart && resolvedPart.views.includes("3d")) {
      state.lastModelPart = resolvedPart;
    }

    showWorkspace(placeId);
    const isWide = typeof window !== "undefined" && window.innerWidth >= 1120;
    const isDetailView = placeId === "3d" || placeId === "print" || placeId === "fit";
    if (isWide && state.inspectorUserOverride === null) {
      state.inspectorOpen = isDetailView;
      syncDrawerClasses();
    }
    renderSidebar();
    renderMobileNav();

    // Load inspector in parallel
    inspector.load(state.projectHandle, normalizedView);

    const printableParts = state.partsData.all.filter((p) => p.marks.print || p.views.includes("print"));

    switch (placeId) {
      case "3d":
        await stage3d.load(state.projectHandle, normalizedView, resolvedPart, { force });
        break;
      case "parts":
        await partsView.load(state.projectHandle, { partsData: force ? null : state.partsData });
        break;
      case "print":
        await printView.load(state.projectHandle, normalizedView, { printableParts, force });
        break;
      case "fit":
        await fitView.load(state.projectHandle, normalizedView, {
          checksData: state.checksData,
          partsData: state.partsData,
          force,
        });
        break;
      case "build":
        await bomView.load(state.projectHandle, normalizedView);
        break;
      case "check":
        await checksView.load(state.projectHandle, { checksData: force ? null : state.checksData, force });
        break;
      case "change":
        await changesView.load(state.projectHandle, normalizedView);
        break;
      case "guide":
        await guidesView.load(state.projectHandle, normalizedView);
        break;
    }
  }

  async function loadProjectMetadata(handle) {
    const [partsRes, checksRes] = await Promise.all([
      tunnel.call("parts.list", cleanParams({ project: handle })).catch(() => ({ sections: [] })),
      tunnel.call("checks.list", cleanParams({ project: handle })).catch(() => ({ checks: [] })),
    ]);
    state.partsData = normalizeParts(partsRes);
    state.checksData = normalizeChecks(checksRes);
    state.lastModelPart = state.partsData.all.find((p) => p.views.includes("3d")) || null;
    renderSidebar();
    renderMobileNav();
  }

  async function selectProject(handle, { initialView = null } = {}) {
    state.projectHandle = handle;
    state.lastModelPart = null;
    renderProjectSwitcher();
    renderSidebar();
    renderMobileNav();

    if (!handle) {
      showWorkspace("parts");
      inspector.load(null, null);
      return;
    }

    await loadProjectMetadata(handle);

    if (initialView) {
      await navigateTo(initialView);
    } else if (state.lastModelPart && state.partsData.total <= 2) {
      await navigateTo({ view: "3d", name: state.lastModelPart.name }, { part: state.lastModelPart });
    } else {
      await navigateTo({ view: "parts" });
    }
  }

  async function refreshProjects({ showToast = false } = {}) {
    try {
      const res = await tunnel.call("projects.list", {});
      const norm = normalizeProjects(res);
      state.loadingInitial = false;
      state.projects = norm.projects;
      if (norm.hostName) state.hostName = norm.hostName;
      if (norm.active) {
        state.macView = norm.active;
        renderMacNowPill();
      }
      renderConnectionStatus();
      renderProjectSwitcher();

      if (!state.projects.length) {
        state.projectHandle = null;
        showWorkspace("parts");
        renderSidebar();
        renderMobileNav();
        if (showToast) toast("No projects open on Mac yet");
        return;
      }

      const stillValid = state.projects.some((p) => p.handle === state.projectHandle);
      if (!stillValid) {
        const preferred =
          (norm.active?.project && state.projects.some((p) => p.handle === norm.active.project)
            ? norm.active.project
            : state.projects[0].handle);
        const startView =
          norm.active?.project === preferred && norm.active?.view ? norm.active.view : null;
        await selectProject(preferred, { initialView: startView });
      } else {
        renderSidebar();
        renderMobileNav();
      }
    } catch (err) {
      state.loadingInitial = false;
      toast(`Could not load projects: ${err?.message || err}`, "bad");
    }
  }

  // --- Live Tunnel Events & Status Subscriptions ---
  const unsubEvent = tunnel.onEvent?.((ev) => {
    if (!ev || typeof ev !== "object") return;
    switch (ev.event) {
      case "projects.changed": {
        const norm = normalizeProjects({ projects: ev.projects });
        state.projects = norm.projects;
        renderProjectSwitcher();
        if (!state.projects.length) {
          state.projectHandle = null;
          showWorkspace("parts");
          renderSidebar();
          renderMobileNav();
        } else if (!state.projects.some((p) => p.handle === state.projectHandle)) {
          selectProject(state.projects[0].handle);
        } else {
          renderSidebar();
          renderMobileNav();
        }
        break;
      }
      case "project.changed": {
        if (ev.project !== state.projectHandle) return;
        assets.invalidatePrefix("/api/");
        stage3d.invalidateCache();
        toast("Project updated on Mac");
        loadProjectMetadata(state.projectHandle).then(() => {
          navigateTo(state.currentView, { force: true });
        });
        break;
      }
      case "checks.changed": {
        if (ev.project !== state.projectHandle) return;
        tunnel
          .call("checks.list", cleanParams({ project: state.projectHandle }))
          .then((res) => {
            state.checksData = normalizeChecks(res);
            renderSidebar();
            renderMobileNav();
            if (normalizePlace(state.currentView?.view) === "check") {
              checksView.load(state.projectHandle, { checksData: state.checksData });
            }
          })
          .catch(() => {});
        break;
      }
      case "thumb.ready": {
        if (ev.project && ev.name) {
          partsView.onThumbReady(ev.project, ev.name);
        }
        break;
      }
      case "mac.view": {
        state.macView = { project: ev.project, view: ev.view, title: ev.title || ev.view?.name || ev.view?.view };
        renderMacNowPill();
        if (state.followMac) {
          jumpToMacView(state.macView);
        }
        break;
      }
      case "session.revoked": {
        state.status = { state: "revoked", reason: ev.reason || "Access was revoked on the Mac." };
        renderConnectionStatus();
        break;
      }
    }
  });

  const unsubStatus = tunnel.onStatus?.((st) => {
    if (!st) return;
    const prev = state.status.state;
    state.status = { state: st.state || "offline", reason: st.reason || "" };
    renderConnectionStatus();
    if (prev !== "connected" && state.status.state === "connected") {
      toast(`Reconnected to ${state.hostName}`, "good");
      refreshProjects();
    }
  });

  // Close popovers on outside click & resize handler
  const onDocClick = () => {
    if (state.devicePopoverOpen) {
      state.devicePopoverOpen = false;
      state.confirmUnpair = false;
      renderDevicePopover();
    }
  };
  let lastWasMobile = typeof window !== "undefined" && window.innerWidth < 860;
  const onResize = () => {
    const isMobile = typeof window !== "undefined" && window.innerWidth < 860;
    if (isMobile && !lastWasMobile) {
      state.inspectorOpen = false;
      state.moreSheetOpen = false;
      renderMoreSheet();
    }
    lastWasMobile = isMobile;
    syncDrawerClasses();
  };
  document.addEventListener("click", onDocClick);
  window.addEventListener("resize", onResize);

  // Initial render & boot
  applyTheme();
  renderConnectionStatus();
  renderPwaBanner();
  renderProjectSwitcher();
  renderSidebar();
  renderMobileNav();
  syncDrawerClasses();
  refreshProjects();

  function unmount() {
    unsubEvent?.();
    unsubStatus?.();
    mediaDark.removeEventListener?.("change", onMediaThemeChange);
    document.removeEventListener("click", onDocClick);
    window.removeEventListener("resize", onResize);
    stage3d.destroy();
    partsView.destroy();
    printView.destroy();
    assets.clear();
    clear(root);
  }
  unmount.unmount = unmount;
  return unmount;
}
