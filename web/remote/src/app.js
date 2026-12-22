// Bomcad Remote Access — Laptop-Served Mobile/Tablet PWA Shell
// Mounted by docs/remote/boot.mjs via `export function mount(root, tunnel, session)`.
// Separated from ../../viewer/bomcad-viewer.js registration (in main.js) so shell behavior
// is directly unit-testable in Node alongside pure API & navigation modules.

import {
  AssetUrlCache,
  cleanParams,
  defaultViewForPart,
  normalizeChecks,
  normalizeParts,
  normalizeProjects,
} from "./api.js";
import { applicationAccess } from "./application.js";
import { bomcadMark, clear, createToaster, h, icon } from "./dom.js";
import { createE2eeFetch } from "./e2ee-fetch.js";
import {
  AREA_LABELS,
  DESTINATIONS,
  SELECTION_MODES,
  assessSelectionForMode,
  availableTenants,
  declaredFitsFromChecks,
  destinationForView,
  findPartByName,
  getPrintableParts,
  isSelectionModeView,
  normalizeViewKind,
  partSupportsMode,
  supportedAreas,
  switchSelectionMode,
} from "./navigation.js";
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

function viewportWidth() {
  return typeof window !== "undefined" && Number.isFinite(window.innerWidth) ? window.innerWidth : 1280;
}

export function mount(root, tunnel, session = {}) {
  clear(root);

  const assets = new AssetUrlCache(tunnel, 150);

  const state = {
    themePref: readStorage(STORAGE_THEME) || "auto", // "auto" | "light" | "dark"
    status: { state: "connected", reason: "" },
    hostName: session.hostName || "Mac",
    areas: supportedAreas(session, null, null),
    tenants: availableTenants(session, null, null),
    activeTenant: null,
    lastProjectsMeta: null,
    projects: [],
    projectHandle: null,
    partsData: { sections: [], all: [], total: 0 },
    checksData: { checks: [], counts: { total: 0, pass: 0, fail: 0, measuring: 0, unmeasured: 0 } },
    currentView: { view: "parts" },
    selectedPartName: null,
    savedPrint: null, // { partName, component, color }
    savedFit: null, // { partName, fitName, pose, map }
    followMac: false,
    macView: null, // { project, view, title }
    sidebarOpen: true,
    inspectorOpen: false,
    inspectorUserOverride: null,
    macSheetOpen: false,
    devicePopoverOpen: false,
    confirmUnpair: false,
    pwaDismissed: readStorage(STORAGE_PWA_DISMISSED) === "1",
    loadingInitial: true,
  };

  const mediaDark =
    typeof window !== "undefined" && typeof window.matchMedia === "function"
      ? window.matchMedia("(prefers-color-scheme: dark)")
      : { matches: false, addEventListener: () => {}, removeEventListener: () => {} };

  function getEffectiveTheme() {
    if (state.themePref === "dark") return "dark";
    if (state.themePref === "light") return "light";
    return mediaDark.matches ? "dark" : "light";
  }

  // Shell DOM container
  const shell = h("div", { class: "bc-shell", dataset: { area: "engineering" } });
  root.appendChild(shell);
  const toast = createToaster(shell);

  let paired = null;

  const fetchApi = createE2eeFetch({
    tunnel,
    getProject: () => state.projectHandle,
    getTenant: () => state.activeTenant,
    isActive: () => state.status.state === "connected",
  });

  // Shared context passed into every workspace view
  const ctx = {
    tunnel,
    session,
    assets,
    toast,
    fetchApi,
    getEffectiveTheme,
    navigate: (viewObj, opts = {}) => navigateTo(viewObj, opts),
    openOnMac: (viewObj) => openOnMac(viewObj || currentMacView()),
    openInspector: () => {
      state.inspectorOpen = true;
      state.inspectorUserOverride = true;
      state.macSheetOpen = false;
      renderMacSheet();
      syncDrawerClasses();
    },
    onPrintStateChanged: (info) => {
      if (info?.partName) state.savedPrint = { ...info };
    },
    onFitStateChanged: (info) => {
      if (info?.partName) state.savedFit = { ...info };
    },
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

  function currentMacView() {
    const kind = normalizeViewKind(state.currentView?.view);
    if (kind === "print") return printView.getView();
    if (kind === "fit") return fitView.getView();
    if (kind === "build") return bomView.getView();
    return state.currentView;
  }

  // --- Shared Project Pickers (Sidebar + Phone bar stay synced) ---
  function makeProjectSelect(idSuffix) {
    return h("select", {
      class: "bc-project-select",
      dataset: { role: `project-select-${idSuffix}` },
      "aria-label": "Active Mac project",
      onChange: (e) => {
        const next = e.target.value;
        if (next && next !== state.projectHandle) {
          selectProject(next);
        }
      },
    });
  }

  const sidebarProjectSelect = makeProjectSelect("sidebar");
  const sidebarProjectCount = h("span", { class: "bc-project-count bc-num" }, "0");
  const sidebarProjectMeta = h("div", { class: "bc-project-meta" }, "Waiting for Mac…");

  const mobileProjectSelect = makeProjectSelect("mobile");
  const mobileProjectCount = h("span", { class: "bc-project-count bc-num" }, "0");

  // --- Upper-Left Area Block (Sidebar on Tablet/Desktop, Topbar on Phone) ---
  const areaHostLabel = h("span", { class: "bc-area-host" }, `Paired · ${state.hostName}`);
  const areaLinksEl = h("div", { class: "bc-area-extra hidden" });

  const sidebarAreaHeader = h(
    "div",
    { class: "bc-area-header", dataset: { areaHeader: "engineering" } },
    h(
      "button",
      {
        class: "bc-area-brand",
        type: "button",
        title: "Engineering — Parts catalog",
        onClick: chooseArea,
      },
      bomcadMark(22),
      h(
        "span",
        { class: "bc-area-copy" },
        h("strong", { class: "bc-area-title" }, AREA_LABELS.engineering),
        areaHostLabel,
      ),
    ),
    areaLinksEl,
  );

  const sidebarProjectCaret = icon("chevronDown", 14, "bc-select-caret");
  const sidebarProjectWrap = h(
    "div",
    { class: "bc-project-select-wrap" },
    sidebarProjectSelect,
    sidebarProjectCaret,
  );
  const sidebarProjectBlock = h(
    "div",
    { class: "bc-sidebar-project", role: "region", "aria-label": "Project picker" },
    h(
      "div",
      { class: "bc-sidebar-project-head" },
      h("span", { class: "bc-sidebar-project-label" }, icon("folder", 13), "Project"),
      sidebarProjectCount,
    ),
    sidebarProjectWrap,
    sidebarProjectMeta,
  );

  // --- Top Header Bar ---
  const btnSidebarToggle = h(
    "button",
    {
      class: "bc-icon-btn bc-desktop-only",
      type: "button",
      title: "Toggle sidebar",
      "aria-label": "Toggle sidebar",
      "aria-expanded": "true",
      onClick: () => {
        state.sidebarOpen = !state.sidebarOpen;
        syncDrawerClasses();
      },
    },
    icon("sidebar", 16),
  );

  const mobileAreaBrand = h(
    "button",
    {
      class: "bc-mobile-area-brand bc-mobile-only",
      type: "button",
      title: "Engineering — Parts catalog",
      onClick: chooseArea,
    },
    bomcadMark(20),
    h("span", { class: "bc-mobile-area-title" }, AREA_LABELS.engineering),
  );

  const collapsedCrumbText = h("span", { class: "bc-topbar-crumb-project" }, "No project");
  const collapsedCrumb = h(
    "button",
    {
      class: "bc-topbar-crumb bc-desktop-only",
      type: "button",
      title: "Show Engineering sidebar",
      onClick: () => {
        state.sidebarOpen = true;
        syncDrawerClasses();
      },
    },
    bomcadMark(18),
    h("strong", { class: "bc-topbar-crumb-area" }, AREA_LABELS.engineering),
    h("span", { class: "bc-topbar-crumb-sep", "aria-hidden": "true" }, "/"),
    collapsedCrumbText,
  );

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

  const mobileMacNowPill = h("button", {
    class: "bc-mac-now bc-mac-now--compact hidden",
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
      onClick: () => openOnMac(currentMacView()),
    },
    icon("mac", 14),
    h("span", { class: "bc-btn-label" }, "Open on Mac"),
  );

  const mobileFollowDot = h("span", { class: "bc-follow-dot bc-follow-dot--corner hidden", "aria-hidden": "true" });
  const btnMobileMac = h(
    "button",
    {
      class: "bc-icon-btn bc-mobile-only bc-mobile-mac-btn",
      type: "button",
      title: "Mac controls (Follow Mac, Open on Mac)",
      "aria-label": "Mac controls",
      "aria-expanded": "false",
      "aria-haspopup": "dialog",
      onClick: (e) => {
        e.stopPropagation();
        state.macSheetOpen = !state.macSheetOpen;
        if (state.macSheetOpen) {
          state.inspectorOpen = false;
          state.devicePopoverOpen = false;
          renderDevicePopover();
        }
        renderMacSheet();
        syncDrawerClasses();
      },
    },
    icon("mac", 16),
    mobileFollowDot,
  );

  const statusDot = h("span", { class: "bc-conn-dot is-connected", "aria-hidden": "true" });
  const statusText = h("span", { class: "bc-conn-text" }, `Connected · ${state.hostName}`);
  const statusBadge = h(
    "button",
    {
      class: "bc-conn-pill",
      type: "button",
      title: "Connection & device settings",
      "aria-label": "Connection and device settings",
      "aria-expanded": "false",
      "aria-haspopup": "dialog",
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
      title: "Switch appearance",
      "aria-label": "Switch light or dark theme",
      onClick: () => toggleTheme(),
    },
    icon("moon", 16),
  );

  const btnInspectorToggle = h(
    "button",
    {
      class: "bc-icon-btn",
      type: "button",
      title: "Toggle Details inspector",
      "aria-label": "Toggle Details inspector",
      "aria-expanded": "false",
      onClick: () => {
        state.inspectorOpen = !state.inspectorOpen;
        state.inspectorUserOverride = state.inspectorOpen;
        if (state.inspectorOpen && state.macSheetOpen) {
          state.macSheetOpen = false;
          renderMacSheet();
        }
        syncDrawerClasses();
      },
    },
    icon("inspector", 16),
  );

  const devicePopover = h("div", {
    class: "bc-glass bc-popover bc-device-popover hidden",
    role: "dialog",
    "aria-label": "Connection and device settings",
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
      collapsedCrumb,
      mobileAreaBrand,
      macNowPill,
    ),
    h(
      "div",
      { class: "bc-topbar-right" },
      followBtn,
      btnOpenOnMac,
      btnMobileMac,
      deviceWrap,
      themeBtn,
      btnInspectorToggle,
    ),
  );

  // Phone-only Project picker stacked directly beneath upper-left "Engineering"
  const mobileProjectCaret = icon("chevronDown", 13, "bc-select-caret");
  const mobileProjectPicker = h(
    "div",
    { class: "bc-mobile-project-picker" },
    icon("folder", 14, "bc-mobile-project-icon"),
    mobileProjectSelect,
    mobileProjectCaret,
    mobileProjectCount,
  );
  const mobileProjectBar = h(
    "div",
    { class: "bc-mobile-project-bar bc-mobile-only", role: "region", "aria-label": "Project picker" },
    mobileProjectPicker,
    mobileMacNowPill,
  );

  // Non-intrusive connection status banner (only shown when reconnecting/offline/revoked)
  const connBanner = h("div", { class: "bc-conn-banner hidden", role: "alert" });

  // Dismissible Install PWA prompt bar
  const pwaBanner = h("div", { class: "bc-pwa-banner hidden" });

  // --- Left Collapsible Sidebar (Tablet/Desktop): Engineering -> Project -> 5 Destinations -> Parts ---
  const navPlacesEl = h("nav", { class: "bc-nav-places", "aria-label": "Project destinations" });
  const navPartsEl = h("div", { class: "bc-nav-parts" });
  const sidebar = h(
    "aside",
    { class: "bc-sidebar", "aria-label": "Engineering navigation" },
    sidebarAreaHeader,
    sidebarProjectBlock,
    navPlacesEl,
    navPartsEl,
  );

  // --- Unified Selection Mode Bar (3D / Print / Fit as modes of the same selection) ---
  const selectionBackBtn = h(
    "button",
    {
      class: "bc-sel-back",
      type: "button",
      title: "Return to Parts catalog",
      "aria-label": "Back to Parts",
      onClick: () => navigateTo({ view: "parts" }),
    },
    icon("arrowLeft", 15),
    h("span", null, "Parts"),
  );

  const selectionSelect = h("select", {
    class: "bc-selection-select",
    "aria-label": "Selected part",
    onChange: () => {
      const nextName = selectionSelect.value;
      if (!nextName) return;
      const mode = isSelectionModeView(state.currentView?.view)
        ? normalizeViewKind(state.currentView?.view)
        : "3d";
      const part = findPartByName(state.partsData, nextName);
      if (part) {
        state.selectedPartName = part.name;
        navigateTo({ view: mode, name: part.name }, { part });
      }
    },
  });

  const selectionModeTabs = h("div", {
    class: "bc-seg bc-seg--inline bc-mode-bar-tabs",
    role: "tablist",
    "aria-label": "Selection mode",
  });

  const selectionBar = h(
    "div",
    {
      class: "bc-selection-bar hidden",
      role: "region",
      "aria-label": "Active selection and mode",
    },
    h(
      "div",
      { class: "bc-selection-bar-left" },
      selectionBackBtn,
      h("span", { class: "bc-selection-sep", "aria-hidden": "true" }, "/"),
      h(
        "div",
        { class: "bc-selection-picker-wrap" },
        selectionSelect,
        icon("chevronDown", 13, "bc-select-caret"),
      ),
    ),
    selectionModeTabs,
  );

  // --- Center Main Workspace ---
  const emptyProjectsTitle = h("h1", null, "Open a project in Bomcad on your Mac");
  const emptyProjectsSub = h(
    "p",
    null,
    `Connected securely to ${state.hostName}. As soon as you open a project folder in Bomcad for Mac, it will appear here automatically.`,
  );
  const emptyProjectsActions = h("div", { class: "bc-empty-actions" });
  const emptyProjectsEl = h(
    "div",
    { class: "bc-empty-screen hidden" },
    bomcadMark(52),
    emptyProjectsTitle,
    emptyProjectsSub,
    emptyProjectsActions,
  );

  const mainStage = h(
    "main",
    { class: "bc-main" },
    selectionBar,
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

  // Scrim for mobile inspector sheet / Mac sheet
  const sheetBackdrop = h("div", {
    class: "bc-backdrop hidden",
    onClick: () => {
      state.inspectorOpen = false;
      state.macSheetOpen = false;
      syncDrawerClasses();
      renderMacSheet();
    },
  });

  const bodyGrid = h("div", { class: "bc-body" }, sidebar, mainStage, inspector.el, sheetBackdrop);

  // --- Mobile Bottom Destination Bar (exact 5 destinations: Parts, Materials, Checks, Changes, Guides) ---
  const mobileBar = h("nav", { class: "bc-mobile-bar", "aria-label": "Project destinations" });
  const macSheet = h("div", {
    class: "bc-glass bc-more-sheet hidden",
    role: "dialog",
    "aria-label": "Mac controls",
    onClick: (e) => e.stopPropagation(),
  });

  shell.append(topbar, mobileProjectBar, connBanner, pwaBanner, bodyGrid, mobileBar, macSheet);

  // --- Theme management ---
  function setThemePref(pref) {
    state.themePref = pref === "dark" || pref === "light" ? pref : "auto";
    writeStorage(STORAGE_THEME, state.themePref);
    applyTheme();
    if (state.devicePopoverOpen) renderDevicePopover();
  }

  function applyTheme() {
    const eff = getEffectiveTheme();
    shell.dataset.theme = eff;
    if (document.documentElement) {
      document.documentElement.dataset.theme = eff;
      if (document.documentElement.style) {
        document.documentElement.style.colorScheme = eff;
      }
    }
    const metaTheme = document.querySelector?.('meta[name="theme-color"]');
    if (metaTheme) {
      metaTheme.setAttribute("content", eff === "dark" ? "#172428" : "#ffffff");
    }
    stage3d.setTheme(eff);
    clear(themeBtn);
    themeBtn.appendChild(icon(eff === "dark" ? "sun" : "moon", 16));
    const nextLabel = eff === "dark" ? "Switch to Light appearance" : "Switch to Dark appearance";
    themeBtn.title = nextLabel;
    themeBtn.setAttribute("aria-label", nextLabel);
  }

  function toggleTheme() {
    setThemePref(getEffectiveTheme() === "dark" ? "light" : "dark");
  }

  const onMediaThemeChange = () => {
    if (state.themePref === "auto") applyTheme();
  };
  mediaDark.addEventListener?.("change", onMediaThemeChange);

  // --- Drawers & Popovers ---
  function syncDrawerClasses() {
    shell.classList.toggle("is-sidebar-collapsed", !state.sidebarOpen);
    shell.classList.toggle("is-inspector-open", state.inspectorOpen);
    btnSidebarToggle.setAttribute("aria-expanded", String(state.sidebarOpen));
    btnInspectorToggle.classList.toggle("is-active", state.inspectorOpen);
    btnInspectorToggle.setAttribute("aria-expanded", String(state.inspectorOpen));
    btnMobileMac.classList.toggle("is-active", state.macSheetOpen || state.followMac);
    btnMobileMac.setAttribute("aria-expanded", String(state.macSheetOpen));
    mobileFollowDot.classList.toggle("hidden", !state.followMac);
    const isMobile = viewportWidth() < 860;
    const showBackdrop = isMobile && (state.inspectorOpen || state.macSheetOpen);
    sheetBackdrop.classList.toggle("hidden", !showBackdrop);
  }

  function toggleDevicePopover() {
    state.devicePopoverOpen = !state.devicePopoverOpen;
    state.confirmUnpair = false;
    if (state.devicePopoverOpen && state.macSheetOpen) {
      state.macSheetOpen = false;
      renderMacSheet();
    }
    renderDevicePopover();
    syncDrawerClasses();
  }

  function renderDevicePopover() {
    devicePopover.classList.toggle("hidden", !state.devicePopoverOpen);
    statusBadge.setAttribute("aria-expanded", String(state.devicePopoverOpen));
    if (!state.devicePopoverOpen) return;
    clear(devicePopover);

    const appearanceSeg = h(
      "div",
      { class: "bc-seg bc-seg--inline bc-appearance-seg", role: "radiogroup", "aria-label": "Appearance" },
      ...[
        { id: "auto", label: "Auto" },
        { id: "light", label: "Light" },
        { id: "dark", label: "Dark" },
      ].map((opt) =>
        h(
          "button",
          {
            class: `bc-seg-btn ${state.themePref === opt.id ? "is-active" : ""}`,
            type: "button",
            role: "radio",
            "aria-checked": String(state.themePref === opt.id),
            onClick: () => setThemePref(opt.id),
          },
          opt.label,
        ),
      ),
    );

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
                  renderDevicePopover();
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
        kvRow(
          "Scope",
          state.areas.length > 1
            ? state.areas.map((a) => AREA_LABELS[a] || a).join(" · ")
            : "Engineering · Paired Host",
        ),
        kvRow("Device", session.label || "Paired device"),
        session.prefix ? kvRow("Key", session.prefix, true) : null,
        session.appVersion ? kvRow("Bomcad", `v${session.appVersion}`, true) : null,
      ),
      h("div", { class: "bc-popover-section" }, h("span", { class: "bc-kv-label" }, "Appearance"), appearanceSeg),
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
    statusText.textContent = s === "connected" ? `Connected · ${state.hostName}` : statusLabel();
    areaHostLabel.textContent = s === "connected" ? `Paired · ${state.hostName}` : `${statusLabel()} · ${state.hostName}`;
    renderEmptyWorkspace();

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

  function openArea(areaId, tenantSlug = state.activeTenant) {
    if (areaId === "engineering") {
      if (state.projectHandle) {
        navigateToDestination("parts");
      } else if (paired.scope?.tenants?.length > 0 || Boolean(paired.scope?.operations)) {
        paired.open(shell, "engineering", {
          projectName: "",
          hostName: state.hostName,
          theme: getEffectiveTheme(),
          tenant: tenantSlug,
        });
      }
      return;
    }
    if (paired.scope?.[areaId]) {
      const project = activeProject();
      paired.open(shell, areaId, {
        projectName: project?.name || "",
        hostName: state.hostName,
        theme: getEffectiveTheme(),
        tenant: tenantSlug,
      });
      return;
    }
    const href = session?.areaUrls?.[areaId] || null;
    if (href && typeof window !== "undefined") {
      window.open?.(href, "_blank", "noopener,noreferrer");
    }
  }

  function renderEmptyWorkspace() {
    clear(emptyProjectsActions);
    const hasOps = Boolean(paired?.scope?.operations);
    const hasBooks = Boolean(paired?.scope?.books);
    const hasStandaloneAreas = hasOps || hasBooks;

    if (hasStandaloneAreas) {
      emptyProjectsTitle.textContent = `Connected to ${state.hostName}`;
      emptyProjectsSub.textContent =
        "No CAD project is open right now — switch directly to Operations or Books below, or open a CAD folder on your host for Engineering.";

      if (state.tenants.length > 1) {
        const tenantSelect = h(
          "select",
          {
            class: "bc-tenant-select",
            dataset: { role: "empty-tenant-select" },
            "aria-label": "Active tenant",
            onChange: (e) => {
              state.activeTenant = e.target.value || null;
              renderAreaCapabilities();
            },
          },
          ...state.tenants.map((t) =>
            h("option", { value: t.slug, selected: t.slug === state.activeTenant }, t.name),
          ),
        );
        emptyProjectsActions.appendChild(tenantSelect);
      }

      if (hasOps) {
        emptyProjectsActions.appendChild(
          h(
            "button",
            {
              class: "bc-btn bc-btn--primary",
              type: "button",
              dataset: { emptyArea: "operations" },
              onClick: () => openArea("operations"),
            },
            "Open Operations",
          ),
        );
      }
      if (hasBooks) {
        emptyProjectsActions.appendChild(
          h(
            "button",
            {
              class: hasOps ? "bc-btn" : "bc-btn bc-btn--primary",
              type: "button",
              dataset: { emptyArea: "books" },
              onClick: () => openArea("books"),
            },
            "Open Books",
          ),
        );
      }
    } else {
      emptyProjectsTitle.textContent = "Open a project in Bomcad on your Mac";
      emptyProjectsSub.textContent = `Connected securely to ${state.hostName}. As soon as you open a project folder in Bomcad for Mac, it will appear here automatically.`;
    }

    emptyProjectsActions.appendChild(
      h(
        "button",
        {
          class: hasStandaloneAreas ? "bc-btn" : "bc-btn bc-btn--primary",
          type: "button",
          onClick: () => refreshProjects({ showToast: true }),
        },
        icon("refresh", 15),
        "Check again",
      ),
    );
  }

  paired = applicationAccess(tunnel, () => state.projectHandle, (grant) => {
    state.areas = supportedAreas(session, state.lastProjectsMeta, grant);
    state.tenants = availableTenants(session, state.lastProjectsMeta, grant);
    if (
      state.tenants.length > 0 &&
      (!state.activeTenant || !state.tenants.some((t) => t.slug === state.activeTenant))
    ) {
      state.activeTenant = grant?.activeTenant || state.tenants[0].slug;
    } else if (state.tenants.length === 0) {
      state.activeTenant = null;
    }

    const canSwitch = Boolean(grant && (grant.operations || grant.books));
    for (const brand of [sidebarAreaHeader.firstChild, mobileAreaBrand]) {
      brand?.setAttribute("aria-haspopup", canSwitch ? "dialog" : "false");
      brand?.setAttribute("title", canSwitch ? "Switch area" : "Engineering — Parts catalog");
      brand?.classList.toggle("bc-can-switch", canSwitch);
    }
    renderAreaCapabilities();
    renderEmptyWorkspace();
    if (state.devicePopoverOpen) renderDevicePopover();
    inspector.refresh();
  });

  function chooseArea() {
    if (!paired.scope) return navigateToDestination("parts");
    const project = activeProject();
    const activeTenantObj = state.tenants.find((t) => t.slug === state.activeTenant) || state.tenants[0] || null;
    const sheet = h("dialog", { class: "bc-app-picker", "aria-label": "Switch area" });
    const close = () => {
      sheet.close();
      sheet.remove();
    };
    for (const id of ["engineering", "operations", "books"]) {
      if (id !== "engineering" && !paired.scope[id]) continue;
      const subtitle =
        id === "books"
          ? paired.scope.vault || activeTenantObj?.name || state.hostName
          : id === "operations"
            ? activeTenantObj?.name || project?.name || state.hostName
            : project?.name || ((paired.scope.tenants?.length > 0 || Boolean(paired.scope.operations)) ? activeTenantObj?.name || state.hostName : "No CAD project open");
      sheet.appendChild(
        h(
          "button",
          {
            type: "button",
            dataset: { pickerArea: id },
            "aria-current": id === "engineering" ? "true" : "false",
            onClick: () => {
              close();
              openArea(id);
            },
          },
          h("strong", null, AREA_LABELS[id]),
          h("span", null, subtitle),
        ),
      );
    }
    sheet.appendChild(h("button", { type: "button", onClick: close }, "Cancel"));
    sheet.addEventListener("cancel", () => sheet.remove());
    shell.appendChild(sheet);
    sheet.showModal();
  }

  // --- Area Header, Project Switcher, Sidebar & Selection Mode Bar ---
  function activeProject() {
    return state.projects.find((p) => p.handle === state.projectHandle) || null;
  }

  function renderAreaCapabilities() {
    clear(areaLinksEl);
    const extraAreas = state.areas.filter((a) => a !== "engineering");
    const hasInteractiveGrants = Boolean(paired?.scope && (paired.scope.operations || paired.scope.books));

    if (!extraAreas.length && !hasInteractiveGrants) {
      areaLinksEl.classList.add("hidden");
      return;
    }

    if (hasInteractiveGrants) {
      const switcher = h("div", {
        class: "bc-area-switcher",
        role: "group",
        "aria-label": "Switch area",
      });
      for (const areaId of ["engineering", "operations", "books"]) {
        if (areaId !== "engineering" && !paired.scope?.[areaId]) continue;
        switcher.appendChild(
          h(
            "button",
            {
              class: `bc-area-pill ${areaId === "engineering" ? "is-active" : ""}`,
              type: "button",
              dataset: { areaSwitch: areaId },
              "aria-current": areaId === "engineering" ? "true" : "false",
              onClick: () => openArea(areaId),
            },
            AREA_LABELS[areaId] || areaId,
          ),
        );
      }
      areaLinksEl.appendChild(switcher);

      if (state.tenants.length > 1) {
        areaLinksEl.appendChild(
          h(
            "select",
            {
              class: "bc-tenant-select",
              dataset: { role: "sidebar-tenant-select" },
              "aria-label": "Active tenant",
              onChange: (e) => {
                state.activeTenant = e.target.value || null;
                renderEmptyWorkspace();
              },
            },
            ...state.tenants.map((t) =>
              h("option", { value: t.slug, selected: t.slug === state.activeTenant }, t.name),
            ),
          ),
        );
      }
    } else {
      for (const areaId of extraAreas) {
        const href = session?.areaUrls?.[areaId] || null;
        if (!href) continue;
        areaLinksEl.appendChild(
          h(
            "a",
            { class: "bc-area-link", href, rel: "noopener noreferrer" },
            AREA_LABELS[areaId] || areaId,
          ),
        );
      }
    }

    areaLinksEl.classList.toggle("hidden", areaLinksEl.children.length === 0);
  }

  function populateProjectSelect(selectEl) {
    clear(selectEl);
    if (!state.projects.length) {
      selectEl.appendChild(h("option", { value: "" }, "No open projects"));
      selectEl.disabled = true;
      return;
    }
    selectEl.disabled = state.projects.length <= 1;
    for (const p of state.projects) {
      selectEl.appendChild(
        h("option", { value: p.handle, selected: p.handle === state.projectHandle }, p.name),
      );
    }
    if (state.projectHandle) selectEl.value = state.projectHandle;
  }

  function renderProjectSwitcher() {
    populateProjectSelect(sidebarProjectSelect);
    populateProjectSelect(mobileProjectSelect);
    const canSwitch = state.projects.length > 1;
    const countText = String(state.projects.length);
    sidebarProjectCount.textContent = countText;
    mobileProjectCount.textContent = countText;
    sidebarProjectCount.classList.toggle("hidden", !canSwitch);
    mobileProjectCount.classList.toggle("hidden", !canSwitch);
    sidebarProjectWrap.classList.toggle("is-static", !canSwitch);
    mobileProjectPicker.classList.toggle("is-static", !canSwitch);
    sidebarProjectCaret.classList.toggle("hidden", !canSwitch);
    mobileProjectCaret.classList.toggle("hidden", !canSwitch);

    const proj = activeProject();
    collapsedCrumbText.textContent = proj ? proj.name : "No project";
    if (!proj) {
      sidebarProjectMeta.textContent = state.loadingInitial
        ? "Checking open Mac projects…"
        : `Open a folder in Bomcad on ${state.hostName}`;
      return;
    }
    const partsCount = state.partsData.total || proj.counts.parts || 0;
    const checksCount = state.checksData.counts.total || proj.standing.checks || 0;
    const failCount = state.checksData.counts.fail || proj.standing.fail || 0;
    const summaryBits = [`${partsCount} part${partsCount === 1 ? "" : "s"}`];
    if (checksCount > 0) {
      summaryBits.push(failCount > 0 ? `${failCount} failing` : `${checksCount} check${checksCount === 1 ? "" : "s"}`);
    }
    sidebarProjectMeta.textContent = summaryBits.join(" · ");
  }

  function renderSidebar() {
    clear(navPlacesEl);
    clear(navPartsEl);

    const proj = activeProject();
    const activeDest = destinationForView(state.currentView?.view);
    const failCount = state.checksData.counts.fail || proj?.standing?.fail || 0;
    const totalChecks = state.checksData.counts.total || proj?.standing?.checks || 0;

    const countsByDestination = {
      parts: state.partsData.total || proj?.counts?.parts || 0,
      build: 0,
      check: totalChecks,
      change: proj?.counts?.changes || 0,
      guide: proj?.counts?.guides || 0,
    };

    for (const dest of DESTINATIONS) {
      const isCurrent = activeDest === dest.id;
      const count = countsByDestination[dest.id] || 0;
      const showFailDot = dest.id === "check" && failCount > 0;
      navPlacesEl.appendChild(
        h(
          "button",
          {
            class: `bc-nav-item ${isCurrent ? "is-active" : ""}`,
            type: "button",
            disabled: !proj,
            dataset: { destination: dest.id },
            "aria-current": isCurrent ? "page" : null,
            onClick: () => navigateToDestination(dest.id),
          },
          icon(dest.icon, 16),
          h("span", { class: "bc-nav-label" }, dest.label),
          showFailDot ? h("span", { class: "bc-dot-fail", title: `${failCount} failing` }) : null,
          count > 0 ? h("span", { class: "bc-nav-count bc-num" }, String(count)) : null,
        ),
      );
    }

    // Quick-jump parts list in sidebar (highlights stable selectedPartName across 3D/Print/Fit)
    const quickParts = state.partsData.all;
    if (proj && quickParts.length > 0) {
      navPartsEl.appendChild(h("div", { class: "bc-nav-section-head" }, "Parts in Project"));
      const list = h("div", { class: "bc-quick-parts" });
      for (const p of quickParts.slice(0, 32)) {
        const isSelected = Boolean(state.selectedPartName && state.selectedPartName === p.name);
        list.appendChild(
          h(
            "button",
            {
              class: `bc-quick-part ${isSelected ? "is-active" : ""}`,
              type: "button",
              "aria-current": isSelected ? "true" : null,
              onClick: () => selectAndOpenPart(p),
            },
            h("span", { class: "bc-quick-part-name" }, p.title),
            h(
              "span",
              { class: "bc-quick-part-marks" },
              p.marks.print ? icon("layers", 12, "bc-quick-part-print") : null,
              p.marks.failing ? h("span", { class: "bc-dot-fail", title: "Failing check" }) : null,
            ),
          ),
        );
      }
      navPartsEl.appendChild(list);
    }
  }

  function renderSelectionBar() {
    const activeKind = normalizeViewKind(state.currentView?.view);
    const show = Boolean(state.projectHandle) && isSelectionModeView(activeKind);
    selectionBar.classList.toggle("hidden", !show);
    if (!show) return;

    const currentName = state.currentView?.name || state.selectedPartName || "";
    const currentMatchedPart = currentName ? findPartByName(state.partsData, currentName) : null;
    const declaredFit =
      activeKind === "fit" && currentName
        ? declaredFitsFromChecks(state.checksData).find((f) => f.id === currentName) || null
        : null;
    const isFitPair = activeKind === "fit" && currentName.includes("+");
    const selectedPart =
      currentMatchedPart ||
      ((declaredFit || isFitPair) && state.selectedPartName
        ? findPartByName(state.partsData, state.selectedPartName)
        : null);

    // Populate selection picker
    clear(selectionSelect);
    const partsList = state.partsData.all;
    if (!partsList.length) {
      selectionSelect.appendChild(
        h("option", { value: currentName, selected: true }, declaredFit?.name || currentName || "No parts in project"),
      );
      selectionSelect.disabled = true;
    } else {
      selectionSelect.disabled = false;
      const selectedValue = currentMatchedPart ? currentMatchedPart.name : "";
      if (!currentMatchedPart) {
        const label = declaredFit
          ? `Fit: ${declaredFit.name}`
          : isFitPair
            ? `Fit: ${currentName}`
            : currentName
              ? `${currentName} (unavailable)`
              : "Select a part…";
        selectionSelect.appendChild(h("option", { value: "", selected: true }, label));
      }
      for (const p of partsList) {
        selectionSelect.appendChild(
          h("option", { value: p.name, selected: p.name === selectedValue }, p.title),
        );
      }
      if (selectedValue) selectionSelect.value = selectedValue;
    }

    // Populate [ 3D | Print | Fit ] mode tabs for the same selection
    clear(selectionModeTabs);
    const tabButtons = [];
    for (const mode of SELECTION_MODES) {
      const isCurrent = activeKind === mode.id;
      const supported = selectedPart ? partSupportsMode(selectedPart, mode.id) : false;
      const unavailableHint =
        selectedPart && !supported
          ? mode.id === "print"
            ? " (no sliced print)"
            : mode.id === "3d"
              ? " (no 3D model)"
              : ""
          : "";

      const btn = h(
        "button",
        {
          class: `bc-seg-btn ${isCurrent ? "is-active" : ""} ${selectedPart && !supported && mode.id !== "fit" ? "is-muted" : ""}`,
          type: "button",
          role: "tab",
          dataset: { mode: mode.id },
          tabindex: isCurrent ? "0" : "-1",
          "aria-selected": String(isCurrent),
          title: `${mode.label} mode${unavailableHint}`,
          onClick: () => {
            if (isCurrent) return;
            switchActiveSelectionMode(mode.id);
          },
          onKeydown: (ev) => {
            const idx = SELECTION_MODES.findIndex((m) => m.id === mode.id);
            let nextIdx = -1;
            if (ev.key === "ArrowRight") nextIdx = (idx + 1) % SELECTION_MODES.length;
            else if (ev.key === "ArrowLeft") nextIdx = (idx - 1 + SELECTION_MODES.length) % SELECTION_MODES.length;
            else if (ev.key === "Home") nextIdx = 0;
            else if (ev.key === "End") nextIdx = SELECTION_MODES.length - 1;
            if (nextIdx >= 0) {
              ev.preventDefault();
              const targetMode = SELECTION_MODES[nextIdx].id;
              switchActiveSelectionMode(targetMode);
              tabButtons[nextIdx]?.focus?.();
            }
          },
        },
        icon(mode.icon, 14),
        h("span", null, mode.label),
        selectedPart && mode.id === "print" && !supported
          ? h("span", { class: "bc-mode-absent-dot", "aria-hidden": "true" })
          : null,
      );
      tabButtons.push(btn);
      selectionModeTabs.appendChild(btn);
    }
  }

  function renderMobileNav() {
    clear(mobileBar);
    const proj = activeProject();
    const activeDest = destinationForView(state.currentView?.view);
    const failCount = state.checksData.counts.fail || proj?.standing?.fail || 0;

    for (const dest of DESTINATIONS) {
      const isCurrent = activeDest === dest.id;
      const showFailBadge = dest.id === "check" && failCount > 0;
      mobileBar.appendChild(
        h(
          "button",
          {
            class: `bc-mob-tab ${isCurrent ? "is-active" : ""}`,
            type: "button",
            disabled: !proj,
            dataset: { destination: dest.id },
            "aria-current": isCurrent ? "page" : null,
            onClick: () => {
              if (state.macSheetOpen) {
                state.macSheetOpen = false;
                renderMacSheet();
                syncDrawerClasses();
              }
              navigateToDestination(dest.id);
            },
          },
          h(
            "span",
            { class: "bc-mob-icon-wrap" },
            icon(dest.icon, 20),
            showFailBadge ? h("span", { class: "bc-dot-fail bc-dot-fail--corner" }) : null,
          ),
          h("span", { class: "bc-mob-label" }, dest.label),
        ),
      );
    }
  }

  function renderMacSheet() {
    macSheet.classList.toggle("hidden", !state.macSheetOpen);
    btnMobileMac.setAttribute("aria-expanded", String(state.macSheetOpen));
    if (!state.macSheetOpen) return;
    clear(macSheet);

    macSheet.append(
      h("div", { class: "bc-sheet-handle" }, h("span", { class: "bc-sheet-pill" })),
      h(
        "div",
        { class: "bc-popover-head" },
        h("strong", null, `Mac Controls · ${state.hostName}`),
        h(
          "button",
          {
            class: "bc-icon-btn bc-icon-btn--sm",
            type: "button",
            "aria-label": "Close Mac controls",
            onClick: () => {
              state.macSheetOpen = false;
              renderMacSheet();
              syncDrawerClasses();
            },
          },
          icon("close", 15),
        ),
      ),
      h(
        "div",
        { class: "bc-more-actions" },
        state.macView?.title
          ? h(
              "button",
              {
                class: "bc-btn bc-btn--full",
                type: "button",
                onClick: () => {
                  state.macSheetOpen = false;
                  renderMacSheet();
                  syncDrawerClasses();
                  jumpToMacView(state.macView);
                },
              },
              icon("mac", 16),
              `Jump to Mac: ${state.macView.title}`,
            )
          : null,
        h(
          "button",
          {
            class: `bc-btn bc-btn--full ${state.followMac ? "bc-btn--primary" : ""}`,
            type: "button",
            "aria-pressed": String(state.followMac),
            onClick: () => {
              toggleFollowMac();
              renderMacSheet();
            },
          },
          icon("mac", 16),
          state.followMac ? "Following Mac Tab (On)" : "Follow Mac Tab",
        ),
        h(
          "button",
          {
            class: "bc-btn bc-btn--full",
            type: "button",
            disabled: !state.projectHandle,
            onClick: () => {
              state.macSheetOpen = false;
              renderMacSheet();
              syncDrawerClasses();
              openOnMac(currentMacView());
            },
          },
          icon("external", 16),
          "Open Current View on Mac",
        ),
        h(
          "button",
          {
            class: "bc-btn bc-btn--full",
            type: "button",
            onClick: () => {
              state.macSheetOpen = false;
              state.inspectorOpen = true;
              state.inspectorUserOverride = true;
              renderMacSheet();
              syncDrawerClasses();
            },
          },
          icon("inspector", 16),
          "Open Details Inspector",
        ),
      ),
    );
  }

  function renderMacNowPill() {
    const hasMac = Boolean(state.macView?.title);
    for (const pill of [macNowPill, mobileMacNowPill]) {
      if (!hasMac) {
        pill.classList.add("hidden");
        continue;
      }
      clear(pill);
      pill.append(
        icon("mac", 13),
        h("span", { class: "bc-mac-now-text" }, `On Mac: ${state.macView.title}`),
      );
      pill.classList.remove("hidden");
    }
    if (state.macSheetOpen) renderMacSheet();
  }

  function toggleFollowMac() {
    state.followMac = !state.followMac;
    followBtn.classList.toggle("is-active", state.followMac);
    followBtn.setAttribute("aria-pressed", String(state.followMac));
    syncDrawerClasses();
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
        await selectProject(macInfo.project, { initialView: macInfo.view, allowUnlisted: true });
        return;
      }
    }
    await navigateTo(macInfo.view, { allowUnlisted: true });
  }

  // --- Navigation & Workspace Switching ---
  function showWorkspace(viewKind) {
    const hasProject = Boolean(state.projectHandle);
    emptyProjectsEl.classList.toggle("hidden", hasProject || state.loadingInitial);
    for (const [id, el] of Object.entries(viewMap)) {
      el.classList.toggle("hidden", !hasProject || id !== viewKind);
    }
    renderSelectionBar();
  }

  function selectAndOpenPart(part) {
    if (!part) return;
    state.selectedPartName = part.name;
    const activeKind = normalizeViewKind(state.currentView?.view);
    if (isSelectionModeView(activeKind)) {
      // Keep the user's current mode (3D, Print, or Fit) when switching parts from the sidebar!
      navigateTo({ view: activeKind, name: part.name }, { part });
      return;
    }
    const target = defaultViewForPart(part);
    navigateTo(target, { part, openDetails: target.view === "parts" });
  }

  function switchActiveSelectionMode(mode) {
    const nextView = switchSelectionMode({
      mode,
      selectedPartName: state.selectedPartName,
      currentView: state.currentView,
      partsData: state.partsData,
      savedPrint: state.savedPrint,
      savedFit: state.savedFit,
    });
    const part = state.selectedPartName ? findPartByName(state.partsData, state.selectedPartName) : null;
    navigateTo(nextView, { part, keepSelectedPart: true });
  }

  function navigateToDestination(destId) {
    if (!state.projectHandle) return;
    const dest = DESTINATIONS.find((d) => d.id === destId) || DESTINATIONS[0];
    navigateTo({ view: dest.view });
  }

  async function navigateTo(
    viewObj,
    { part = null, force = false, openDetails = false, keepSelectedPart = false, allowUnlisted = false } = {},
  ) {
    if (!state.projectHandle) {
      showWorkspace("parts");
      return;
    }
    const viewKind = normalizeViewKind(viewObj?.view);
    const normalizedView = { ...viewObj, view: viewKind };
    state.currentView = normalizedView;

    const matchedPart =
      part || (normalizedView.name ? findPartByName(state.partsData, normalizedView.name) : null);

    if (matchedPart) {
      state.selectedPartName = matchedPart.name;
    } else if (!keepSelectedPart && isSelectionModeView(viewKind) && normalizedView.name && viewKind !== "fit") {
      // Navigating explicitly to an unlisted/invalid 3D or Print target clears stale part selection
      // so the selection bar reflects the unavailable target honestly.
      state.selectedPartName = null;
    }

    const activeSelectedPart = state.selectedPartName
      ? findPartByName(state.partsData, state.selectedPartName)
      : matchedPart;

    showWorkspace(viewKind);
    const isWide = viewportWidth() >= 1120;
    const isDetailView = isSelectionModeView(viewKind);
    if (openDetails) {
      state.inspectorOpen = true;
      state.inspectorUserOverride = true;
      syncDrawerClasses();
    } else if (isWide && state.inspectorUserOverride === null) {
      state.inspectorOpen = isDetailView;
      syncDrawerClasses();
    }

    partsView.setSelectedPart(state.selectedPartName);
    renderProjectSwitcher();
    renderSidebar();
    renderMobileNav();

    // Load inspector in parallel
    inspector.load(state.projectHandle, normalizedView);

    const printableParts = getPrintableParts(state.partsData);

    switch (viewKind) {
      case "3d": {
        const assessment = assessSelectionForMode({
          mode: "3d",
          view: normalizedView,
          selectedPartName: state.selectedPartName,
          partsData: state.partsData,
          checksData: state.checksData,
          allowUnlisted,
        });
        await stage3d.load(state.projectHandle, normalizedView, assessment.part || matchedPart, {
          force,
          assessment,
        });
        break;
      }
      case "parts":
        await partsView.load(state.projectHandle, {
          partsData: force ? null : state.partsData,
          selectedPart: state.selectedPartName,
        });
        break;
      case "print": {
        const assessment = assessSelectionForMode({
          mode: "print",
          view: normalizedView,
          selectedPartName: state.selectedPartName,
          partsData: state.partsData,
          checksData: state.checksData,
          allowUnlisted,
        });
        await printView.load(state.projectHandle, normalizedView, {
          printableParts,
          force,
          assessment,
          part: assessment.part || activeSelectedPart,
        });
        break;
      }
      case "fit": {
        const assessment = assessSelectionForMode({
          mode: "fit",
          view: normalizedView,
          selectedPartName: state.selectedPartName,
          partsData: state.partsData,
          checksData: state.checksData,
          allowUnlisted,
        });
        await fitView.load(state.projectHandle, normalizedView, {
          checksData: state.checksData,
          partsData: state.partsData,
          force,
          assessment,
          selectedPart: assessment.part || activeSelectedPart,
        });
        break;
      }
      case "build":
        await bomView.load(state.projectHandle, normalizedView);
        break;
      case "check":
        await checksView.load(state.projectHandle, {
          checksData: force ? null : state.checksData,
          force,
        });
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
    renderProjectSwitcher();
    renderSidebar();
    renderMobileNav();
    renderSelectionBar();
  }

  async function selectProject(handle, { initialView = null, allowUnlisted = false } = {}) {
    state.projectHandle = handle;
    paired.refresh();
    state.selectedPartName = null;
    state.savedPrint = null;
    state.savedFit = null;
    renderProjectSwitcher();
    renderSidebar();
    renderMobileNav();

    if (!handle) {
      showWorkspace("parts");
      inspector.load(null, null);
      return;
    }

    await loadProjectMetadata(handle);

    const firstModel = state.partsData.all.find((p) => p.views.includes("3d")) || null;
    if (initialView) {
      await navigateTo(initialView, { allowUnlisted });
    } else if (firstModel && state.partsData.total <= 2) {
      state.selectedPartName = firstModel.name;
      await navigateTo({ view: "3d", name: firstModel.name }, { part: firstModel });
    } else {
      await navigateTo({ view: "parts" });
    }
  }

  async function refreshProjects({ showToast = false } = {}) {
    try {
      const res = await tunnel.call("projects.list", {});
      const norm = normalizeProjects(res);
      state.loadingInitial = false;
      state.lastProjectsMeta = res;
      state.projects = norm.projects;
      state.areas = supportedAreas(session, res, paired.scope);
      state.tenants = availableTenants(session, res, paired.scope);
      renderAreaCapabilities();
      if (norm.hostName) state.hostName = norm.hostName;
      if (norm.active) {
        state.macView = norm.active;
        renderMacNowPill();
      }
      renderConnectionStatus();
      renderProjectSwitcher();

      if (!state.projects.length) {
        state.projectHandle = null;
        state.selectedPartName = null;
        await paired.refresh();
        showWorkspace("parts");
        renderEmptyWorkspace();
        renderSidebar();
        renderMobileNav();
        if (showToast) toast("No CAD projects open on host yet");
        return;
      }

      const stillValid = state.projects.some((p) => p.handle === state.projectHandle);
      if (!stillValid) {
        const preferred =
          norm.active?.project && state.projects.some((p) => p.handle === norm.active.project)
            ? norm.active.project
            : state.projects[0].handle;
        const startView =
          norm.active?.project === preferred && norm.active?.view ? norm.active.view : null;
        await selectProject(preferred, { initialView: startView, allowUnlisted: Boolean(startView) });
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
      case "app.changed":
        if (!ev.project || ev.project === state.projectHandle) paired.refresh();
        break;
      case "projects.changed": {
        const norm = normalizeProjects({ projects: ev.projects });
        state.projects = norm.projects;
        renderProjectSwitcher();
        if (!state.projects.length) {
          state.projectHandle = null;
          state.selectedPartName = null;
          paired.refresh();
          showWorkspace("parts");
          renderEmptyWorkspace();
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
          navigateTo(state.currentView, { force: true, keepSelectedPart: true });
        });
        break;
      }
      case "checks.changed": {
        if (ev.project !== state.projectHandle) return;
        tunnel
          .call("checks.list", cleanParams({ project: state.projectHandle }))
          .then((res) => {
            state.checksData = normalizeChecks(res);
            renderProjectSwitcher();
            renderSidebar();
            renderMobileNav();
            if (normalizeViewKind(state.currentView?.view) === "check") {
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
        paired.reset();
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
    if (state.status.state !== "connected") paired.reset();
    if (prev !== "connected" && state.status.state === "connected") {
      paired.refresh();
      toast(`Reconnected to ${state.hostName}`, "good");
      refreshProjects();
    }
  });

  // Close popovers on outside click, Escape key & resize handler
  const onDocClick = () => {
    if (state.devicePopoverOpen) {
      state.devicePopoverOpen = false;
      state.confirmUnpair = false;
      renderDevicePopover();
    }
    if (state.macSheetOpen) {
      state.macSheetOpen = false;
      renderMacSheet();
      syncDrawerClasses();
    }
  };
  const onKeyDown = (ev) => {
    if (ev.key !== "Escape") return;
    if (state.devicePopoverOpen) {
      state.devicePopoverOpen = false;
      state.confirmUnpair = false;
      renderDevicePopover();
      return;
    }
    if (state.macSheetOpen) {
      state.macSheetOpen = false;
      renderMacSheet();
      syncDrawerClasses();
      return;
    }
    guidesView.closeModal?.();
    if (viewportWidth() < 860 && state.inspectorOpen) {
      state.inspectorOpen = false;
      syncDrawerClasses();
      return;
    }
    if (normalizeViewKind(state.currentView?.view) === "3d") {
      stage3d.clearPick?.();
    }
  };

  let lastWasMobile = viewportWidth() < 860;
  const onResize = () => {
    const isMobile = viewportWidth() < 860;
    if (isMobile && !lastWasMobile) {
      state.inspectorOpen = false;
      state.macSheetOpen = false;
      renderMacSheet();
    }
    lastWasMobile = isMobile;
    syncDrawerClasses();
  };
  document.addEventListener("click", onDocClick);
  document.addEventListener("keydown", onKeyDown);
  if (typeof window !== "undefined") {
    window.addEventListener("resize", onResize);
  }

  // Initial render & boot
  applyTheme();
  renderAreaCapabilities();
  renderConnectionStatus();
  renderPwaBanner();
  renderProjectSwitcher();
  renderSidebar();
  renderMobileNav();
  syncDrawerClasses();
  const initialReady = refreshProjects();

  function unmount() {
    paired.reset();
    unsubEvent?.();
    unsubStatus?.();
    mediaDark.removeEventListener?.("change", onMediaThemeChange);
    document.removeEventListener("click", onDocClick);
    document.removeEventListener("keydown", onKeyDown);
    if (typeof window !== "undefined") {
      window.removeEventListener("resize", onResize);
    }
    stage3d.destroy();
    partsView.destroy();
    printView.destroy();
    toast.clear?.();
    assets.clear();
    clear(root);
  }
  unmount.unmount = unmount;
  unmount.ready = initialReady;
  return unmount;
}
