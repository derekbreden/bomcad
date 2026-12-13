// Pure product hierarchy, capability gating, tenant normalization, and selection-mode
// state machine for the Bomcad Remote paired-device PWA. Kept DOM-free for unit testing.

export const AREA_LABELS = {
  engineering: "Engineering",
  operations: "Operations",
  books: "Books",
};

export const DESTINATIONS = [
  { id: "parts", label: "Parts", icon: "grid", view: "parts" },
  { id: "build", label: "Materials", icon: "bom", view: "build" },
  { id: "check", label: "Checks", icon: "check", view: "check" },
  { id: "change", label: "Changes", icon: "changes", view: "change" },
  { id: "guide", label: "Guides", icon: "guide", view: "guide" },
];

export const SELECTION_MODES = [
  { id: "3d", label: "3D", icon: "cube" },
  { id: "print", label: "Print", icon: "layers" },
  { id: "fit", label: "Fit", icon: "fit" },
];

const KNOWN_AREAS = ["engineering", "operations", "books"];

/**
 * Returns the areas genuinely supported by the active paired connection and host grants.
 * Works both with and without an open CAD project so Operations and Books tenants remain
 * directly reachable over remote pairing.
 */
export function supportedAreas(session = {}, projectMeta = null, pairedScope = null) {
  const out = ["engineering"];
  const add = (raw) => {
    const id = String(raw || "").trim().toLowerCase();
    if (KNOWN_AREAS.includes(id) && !out.includes(id)) {
      out.push(id);
    }
  };

  const advertisedLists = [
    session?.capabilities?.areas,
    session?.areas,
    projectMeta?.capabilities?.areas,
    projectMeta?.areas,
  ];
  for (const list of advertisedLists) {
    if (!Array.isArray(list)) continue;
    for (const raw of list) add(raw);
  }

  if (pairedScope && typeof pairedScope === "object") {
    if (pairedScope.operations) add("operations");
    if (pairedScope.books) add("books");
    if (Array.isArray(pairedScope.tenants)) {
      for (const tenant of pairedScope.tenants) {
        if (Array.isArray(tenant?.areas)) {
          for (const a of tenant.areas) add(a);
        }
      }
    }
  }

  return KNOWN_AREAS.filter((a) => out.includes(a));
}

/**
 * Extracts normalized tenant entries (`{ slug, name, areas }`) advertised by the paired host.
 */
export function availableTenants(session = {}, projectMeta = null, pairedScope = null) {
  const sources = [
    pairedScope?.tenants,
    projectMeta?.tenants,
    session?.tenants,
  ];
  const seen = new Set();
  const out = [];
  for (const src of sources) {
    if (!Array.isArray(src)) continue;
    for (const item of src) {
      if (typeof item === "string") {
        const slug = item.trim();
        if (!slug || seen.has(slug)) continue;
        seen.add(slug);
        out.push({ slug, name: slug, areas: [...KNOWN_AREAS] });
        continue;
      }
      if (!item || typeof item !== "object") continue;
      const slug = String(item.slug || item.id || "").trim();
      if (!slug || seen.has(slug)) continue;
      seen.add(slug);
      const areas = Array.isArray(item.areas)
        ? KNOWN_AREAS.filter((a) => item.areas.map((x) => String(x).toLowerCase()).includes(a))
        : [...KNOWN_AREAS];
      out.push({
        slug,
        name: String(item.display_name || item.name || slug),
        areas: areas.length ? areas : [...KNOWN_AREAS],
      });
    }
  }
  return out;
}

/**
 * Normalizes a raw view name to its internal workspace key.
 */
export function normalizeViewKind(viewName) {
  const v = String(viewName || "").trim().toLowerCase();
  if (!v || v === "parts") return "parts";
  if (v === "3d" || v === "print" || v === "fit") return v;
  if (v === "build" || v === "bom" || v === "cost" || v === "materials") return "build";
  if (v === "check" || v === "checks") return "check";
  if (v === "change" || v === "changes") return "change";
  if (v === "guide" || v === "guides") return "guide";
  return "parts";
}

/**
 * Maps any view (including 3D / Print / Fit selection modes) to its top-level destination.
 * Mirrors Bomcad's Place.holding(...): 3D, Print, and Fit belong under Parts.
 */
export function destinationForView(viewName) {
  const kind = normalizeViewKind(viewName);
  if (kind === "3d" || kind === "print" || kind === "fit" || kind === "parts") {
    return "parts";
  }
  return kind;
}

export function isSelectionModeView(viewName) {
  const kind = normalizeViewKind(viewName);
  return kind === "3d" || kind === "print" || kind === "fit";
}

export function findPartByName(partsData, name) {
  const target = String(name || "").trim();
  if (!target) return null;
  const list = Array.isArray(partsData?.all) ? partsData.all : [];
  const exact = list.find((p) => p.name === target);
  if (exact) return exact;
  const lower = target.toLowerCase();
  const byCase = list.find((p) => p.name.toLowerCase() === lower);
  if (byCase) return byCase;
  const bySubtitle = list.filter((p) => p.subtitle && p.subtitle.toLowerCase() === lower);
  if (bySubtitle.length === 1) return bySubtitle[0];
  return null;
}

export function partSupportsMode(part, mode) {
  if (!part) return false;
  const views = Array.isArray(part.views) ? part.views : [];
  if (mode === "3d") return views.includes("3d");
  if (mode === "print") return Boolean(part.marks?.print) || views.includes("print");
  if (mode === "fit") return views.includes("fit");
  return false;
}

export function getPrintableParts(partsData) {
  const list = Array.isArray(partsData?.all) ? partsData.all : [];
  return list.filter((p) => partSupportsMode(p, "print"));
}

export function declaredFitsFromChecks(checksData) {
  const checks = Array.isArray(checksData?.checks) ? checksData.checks : [];
  return checks
    .filter((c) => c.kind === "fit" && typeof c.id === "string" && c.id.startsWith("fit:"))
    .map((c) => ({ id: c.id.slice(4), name: c.title || c.id.slice(4), state: c.state || "unmeasured" }));
}

export function isDeclaredFitId(checksData, name) {
  const target = String(name || "").trim();
  if (!target) return false;
  return declaredFitsFromChecks(checksData).some((f) => f.id === target);
}

/**
 * Picks the best initial selection mode for a part without discarding its identity.
 * Catalog-only parts (views: []) stay in "3d" only if explicitly forced, otherwise "parts".
 */
export function preferredModeForPart(part) {
  if (!part) return "parts";
  if (partSupportsMode(part, "3d")) return "3d";
  if (partSupportsMode(part, "print")) return "print";
  if (partSupportsMode(part, "fit")) return "fit";
  return "parts";
}

/**
 * Builds the next view when switching between 3D, Print, and Fit for the current selection.
 * Never silently replaces the selected part with an unrelated part.
 */
export function switchSelectionMode({
  mode,
  selectedPartName = null,
  currentView = null,
  partsData = null,
  savedPrint = null,
  savedFit = null,
} = {}) {
  const targetMode = isSelectionModeView(mode) ? normalizeViewKind(mode) : "3d";
  const currentKind = normalizeViewKind(currentView?.view);

  // Preserve the stable part selection first; only fall back to currentView.name when it names a part
  // or when no part was previously selected.
  const stableName =
    selectedPartName ||
    (currentKind !== "fit" && currentView?.name ? currentView.name : null) ||
    (currentView?.name && findPartByName(partsData, currentView.name)?.name) ||
    currentView?.name ||
    null;

  if (!stableName) {
    return { view: targetMode };
  }

  if (targetMode === "print") {
    const view = { view: "print", name: stableName };
    if (savedPrint && savedPrint.partName === stableName) {
      if (savedPrint.component) view.component = savedPrint.component;
      if (savedPrint.color && savedPrint.color !== "type") view.color = savedPrint.color;
    }
    return view;
  }

  if (targetMode === "fit") {
    const view = { view: "fit", name: stableName };
    if (savedFit && savedFit.partName === stableName) {
      if (savedFit.fitName) view.name = savedFit.fitName;
      if (savedFit.pose) view.pose = savedFit.pose;
      if (savedFit.map !== undefined) view.map = savedFit.map;
    }
    return view;
  }

  return { view: "3d", name: stableName };
}

/**
 * Honestly evaluates what a mode view can render for a given selection without fabricating data
 * or silently substituting another part.
 */
export function assessSelectionForMode({
  mode,
  view = {},
  selectedPartName = null,
  partsData = null,
  checksData = null,
  allowUnlisted = false,
} = {}) {
  const kind = normalizeViewKind(mode || view?.view);
  const printableParts = getPrintableParts(partsData);
  const declaredFits = declaredFitsFromChecks(checksData);
  const allParts = Array.isArray(partsData?.all) ? partsData.all : [];
  const requestedName = String(view?.name || selectedPartName || "").trim() || null;

  if (!requestedName) {
    return {
      status: "no-selection",
      mode: kind,
      targetName: null,
      part: null,
      printableParts,
      declaredFits,
      reason: "Choose a part from the catalog to inspect it.",
    };
  }

  const matchedPart = findPartByName(partsData, requestedName);

  if (kind === "fit") {
    const isPair = requestedName.includes("+");
    const isDeclared = declaredFits.some((f) => f.id === requestedName);
    const hasExplicitSides = Boolean(view?.moving && view?.fixed);

    if (matchedPart) {
      return {
        status: "ready",
        mode: "fit",
        targetName: matchedPart.name,
        part: matchedPart,
        isDeclaredFit: isDeclared,
        hasDeclaredMode: partSupportsMode(matchedPart, "fit"),
        printableParts,
        declaredFits,
        reason: "",
      };
    }

    if (isDeclared || isPair || hasExplicitSides) {
      const selectedPart = selectedPartName ? findPartByName(partsData, selectedPartName) : null;
      return {
        status: "ready",
        mode: "fit",
        targetName: requestedName,
        part: selectedPart,
        isDeclaredFit: isDeclared,
        hasDeclaredMode: true,
        printableParts,
        declaredFits,
        reason: "",
      };
    }

    if (allParts.length > 0 && !allowUnlisted) {
      return {
        status: "invalid-selection",
        mode: "fit",
        targetName: requestedName,
        part: null,
        printableParts,
        declaredFits,
        reason: `"${requestedName}" is not a part or declared fit in this project.`,
      };
    }

    return {
      status: "unlisted-allowed",
      mode: "fit",
      targetName: requestedName,
      part: null,
      printableParts,
      declaredFits,
      reason: "",
    };
  }

  if (kind === "print") {
    if (matchedPart) {
      const hasDirectPrint = partSupportsMode(matchedPart, "print");
      const mayHaveAssemblyPrints = Boolean(matchedPart.marks?.assembly || matchedPart.kind === "assembly");
      if (hasDirectPrint || mayHaveAssemblyPrints || view?.component) {
        return {
          status: "ready",
          mode: "print",
          targetName: matchedPart.name,
          part: matchedPart,
          isAssemblyProbe: !hasDirectPrint && mayHaveAssemblyPrints && !view?.component,
          printableParts,
          declaredFits,
          reason: "",
        };
      }
      return {
        status: "absent-print",
        mode: "print",
        targetName: matchedPart.name,
        part: matchedPart,
        printableParts,
        declaredFits,
        reason: `${matchedPart.title} does not have a sliced .gcode.3mf or .gcode file in this project yet.`,
      };
    }

    if (allParts.length > 0 && !allowUnlisted) {
      return {
        status: "invalid-selection",
        mode: "print",
        targetName: requestedName,
        part: null,
        printableParts,
        declaredFits,
        reason: `"${requestedName}" is no longer in this project. It may have been renamed or removed on your host.`,
      };
    }

    return {
      status: "unlisted-allowed",
      mode: "print",
      targetName: requestedName,
      part: null,
      printableParts,
      declaredFits,
      reason: "",
    };
  }

  // 3D mode
  if (matchedPart) {
    if (partSupportsMode(matchedPart, "3d") || view?.was || view?.compare) {
      return {
        status: "ready",
        mode: "3d",
        targetName: matchedPart.name,
        part: matchedPart,
        printableParts,
        declaredFits,
        reason: "",
      };
    }
    return {
      status: "absent-model",
      mode: "3d",
      targetName: matchedPart.name,
      part: matchedPart,
      printableParts,
      declaredFits,
      reason: `${matchedPart.title} is a catalog entry without attached 3D geometry.`,
    };
  }

  if (allParts.length > 0 && !allowUnlisted) {
    return {
      status: "invalid-selection",
      mode: "3d",
      targetName: requestedName,
      part: null,
      printableParts,
      declaredFits,
      reason: `"${requestedName}" is no longer in this project. It may have been renamed or removed on your host.`,
    };
  }

  return {
    status: "unlisted-allowed",
    mode: "3d",
    targetName: requestedName,
    part: null,
    printableParts,
    declaredFits,
    reason: "",
  };
}
