import { rememberPage, pageOwner, returnPage } from "../lib/returnPage";
import { PAGE_ADDRESS } from "../lib/usePageAddress";
import React, { createContext, useCallback, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import {
  formatApiError,
  listenTauriEvent,
  type AuthMeResponse,
  type HanaCoverageResponse,
} from "../api/client";
import {
  DESTINATIONS,
  FULL_CAPABILITIES,
  normalizeCapabilityMap,
  type AuthTenantMembership,
  type BomcadArea,
  type BusinessProfile,
  type CapabilityMap,
  type DensityMode,
  type DestinationId,
  type HanaSandboxDelta,
  type HanaTenantMeta,
  type InspectedRecord,
  type TenantSummary,
  type ThemeMode,
  type UnitDisplayMode,
} from "../types/domain";
import { browserStart, inBrowserSample, initialSample, linkedSample, sampleAt, samplePages } from "../lib/browserSample";
import { findStudio, requestedStart, studioFor } from "../lib/studios";
import { DEMO_TENANTS } from "../data/demoWorkspace";
import { BKQ_COVERAGE_SUMMARY, isHanaSandboxTenant } from "../data/hanaSandboxData";
import {
  isHanaActiveFromCoverage,
  normalizeBusinessProfile,
  readShowAllWorkspacesPreference,
  writeShowAllWorkspacesPreference,
} from "../lib/profiles";
import { emitNavHints, peekNavHint, queueNavHints } from "../lib/navHints";
import { addressOf, DEFAULT_BY_AREA, parseBomcadDeepLink, resolveRouteTarget } from "../lib/routing";

export interface ActiveHanaMeta extends HanaTenantMeta {
  /** Human-readable SAP source SID / label shown in badges (mirrors `sid`). */
  sourceSystem: string;
}

export interface ToastItem {
  id: string;
  tone: "ok" | "warn" | "error" | "info";
  title: string;
  detail?: string;
}

export interface ExternalRouteDetail {
  area?: string;
  route?: string;
  tenant?: string;
  theme?: string;
  density?: string;
  deepLink?: string;
}

function asNonEmptyString(val: unknown): string | null {
  if (typeof val !== "string") return null;
  const trimmed = val.trim();
  return trimmed.length > 0 ? trimmed : null;
}

function asStringArray(val: unknown): string[] {
  if (!Array.isArray(val)) return [];
  return val
    .map((item) => (typeof item === "string" ? item.trim() : String(item ?? "").trim()))
    .filter((item) => item.length > 0);
}

function deriveHanaSourceSystem(
  coverage: Record<string, unknown>,
  tenantSlug: string,
): string {
  const direct =
    asNonEmptyString(coverage.sid) ??
    asNonEmptyString(coverage.source_system) ??
    asNonEmptyString(coverage.sourceSystem);
  if (direct) return direct;

  const sourceLabel = asNonEmptyString(coverage.source_label);
  if (sourceLabel) {
    const sidMatch = /\b([A-Z]{2,3}[A-Z0-9]?)\b/.exec(sourceLabel);
    if (sidMatch && sidMatch[1] !== "SAP" && sidMatch[1] !== "SQL" && sidMatch[1] !== "CSV") {
      return sidMatch[1];
    }
    if (sourceLabel.length <= 16) return sourceLabel;
  }

  const sandboxId = asNonEmptyString(coverage.sandbox_id);
  if (sandboxId) {
    if (/^[A-Za-z][A-Za-z0-9]{1,5}$/.test(sandboxId)) return sandboxId.toUpperCase();
    if (sandboxId.toLowerCase().includes("bkq")) return "BKQ";
    if (sandboxId.length <= 16) return sandboxId.toUpperCase();
  }

  if (tenantSlug.toLowerCase().includes("bkq")) return "BKQ";
  return "HANA";
}

export function buildInactiveHanaMeta(companies: string[] = []): ActiveHanaMeta {
  return {
    active: false,
    sid: "",
    sourceSystem: "",
    mandt: "",
    schema: "",
    piiMasked: false,
    asOfDate: "",
    companies,
    plants: [],
  };
}

/**
 * Enforces T8: activates `hanaMeta.active = true` ONLY when live `/hana/coverage`
 * reports `tables_discovered > 0` or a non-empty `mandt` string. Never activates
 * on empty `{}` 200 OK mocks.
 */
export function buildHanaMetaFromCoverage(
  coverage: HanaCoverageResponse | Record<string, unknown> | null | undefined,
  tenantSlug: string,
  fallbackCompanies: string[] = [],
): ActiveHanaMeta {
  if (!coverage || typeof coverage !== "object" || !isHanaActiveFromCoverage(coverage)) {
    return buildInactiveHanaMeta(fallbackCompanies);
  }
  const rec = coverage as Record<string, unknown>;
  const sourceSystem = deriveHanaSourceSystem(rec, tenantSlug);
  const mandt = asNonEmptyString(rec.mandt) ?? "—";
  const schema = asNonEmptyString(rec.schema) ?? "SAPHANADB";
  const asOfDate = asNonEmptyString(rec.as_of_date) ?? asNonEmptyString(rec.asOfDate) ?? "";
  const companies = asStringArray(rec.companies);
  const plants = asStringArray(rec.plants);
  const tablesDiscovered = Number(rec.tables_discovered ?? 0);
  const tablesImported = Number(rec.tables_imported ?? 0);

  return {
    active: true,
    sid: sourceSystem,
    sourceSystem,
    mandt,
    schema,
    piiMasked: Boolean(rec.pii_masked),
    asOfDate,
    companies: companies.length > 0 ? companies : fallbackCompanies,
    plants,
    tablesDiscovered: Number.isFinite(tablesDiscovered) ? tablesDiscovered : undefined,
    tablesImported: Number.isFinite(tablesImported) ? tablesImported : undefined,
  };
}

interface AppStateContextValue {
  area: BomcadArea;
  destination: DestinationId;
  setArea: (area: BomcadArea) => void;
  navigate: (destination: DestinationId | (string & {}), opts?: { preserveInspector?: boolean }) => void;
  applyExternalRoute: (detail: ExternalRouteDetail) => void;
  handleDeepLink: (rawUrl: string) => void;
  theme: ThemeMode;
  setTheme: (theme: ThemeMode) => void;
  density: DensityMode;
  setDensity: (density: DensityMode) => void;
  unitDisplay: UnitDisplayMode;
  setUnitDisplay: (mode: UnitDisplayMode) => void;
  inspectorOpen: boolean;
  setInspectorOpen: React.Dispatch<React.SetStateAction<boolean>>;
  sidebarOpen: boolean;
  setSidebarOpen: React.Dispatch<React.SetStateAction<boolean>>;
  commandPaletteOpen: boolean;
  setCommandPaletteOpen: React.Dispatch<React.SetStateAction<boolean>>;
  createTenantOpen: boolean;
  setCreateTenantOpen: React.Dispatch<React.SetStateAction<boolean>>;
  authModalOpen: boolean;
  setAuthModalOpen: React.Dispatch<React.SetStateAction<boolean>>;
  agentConnectOpen: boolean;
  setAgentConnectOpen: React.Dispatch<React.SetStateAction<boolean>>;
  needsSetup: boolean;
  setNeedsSetup: (v: boolean) => void;
  selectedPartId: string | null;
  setSelectedPartId: (id: string | null) => void;
  selectedCadFileId: string | null;
  setSelectedCadFileId: (id: string | null) => void;
  focusedProposalId: string | null;
  setFocusedProposalId: (id: string | null) => void;
  liveAuthenticated: boolean;
  isNativeEmbed: boolean;
  tenants: TenantSummary[];
  setTenants: React.Dispatch<React.SetStateAction<TenantSummary[]>>;
  activeTenant: string;
  activeCompany: string;
  activeTenantObj: TenantSummary | undefined;
  activeTenantProfile: BusinessProfile;
  setActiveTenant: (slug: string) => void;
  switchCompany: (slug: string) => void;
  hanaMeta: ActiveHanaMeta;
  setLiveHanaMetaForTenant: (tenant: string, meta: ActiveHanaMeta | null) => void;
  showAllWorkspaces: boolean;
  setShowAllWorkspaces: (showAll: boolean) => void;
  isLiveServerConnected: boolean;
  setIsLiveServerConnected: (live: boolean) => void;
  /** Alias for `isLiveServerConnected`. */
  backendLive: boolean;
  setBackendLive: (live: boolean) => void;
  /** `localOwner`: the one person of a desktop server, whose email is the server's own placeholder. */
  authUser: { email: string; display_name: string; localOwner: boolean } | null;
  setAuthUser: (user: { email: string; display_name: string } | null) => void;
  hydrateAuthSession: (me: AuthMeResponse | null) => void;
  activeRoles: string[];
  capabilities: CapabilityMap;
  inspected: InspectedRecord | null;
  inspect: (record: InspectedRecord) => void;
  clearInspected: () => void;
  toasts: ToastItem[];
  pushToast: (toast: Omit<ToastItem, "id">) => void;
  reportApiError: (actionLabel: string, err: unknown) => void;
  reportLoadError: (what: string, err: unknown) => void;
  dismissToast: (id: string) => void;
  hanaSandboxDeltas: HanaSandboxDelta[];
  hanaCreditReleasedOrders: string[];
  simulateHanaOrderReleasePreview: (orderId: string, detail?: string) => void;
  resetHanaSandboxPreview: () => void;
}

const AppStateContext = createContext<AppStateContextValue | null>(null);

function readStorage<T extends string>(key: string, allowed: readonly T[], fallback: T): T {
  try {
    const val = localStorage.getItem(key) as T | null;
    if (val && allowed.includes(val)) return val;
  } catch {
    // ignore
  }
  return fallback;
}

function readInitialTheme(): ThemeMode {
  if (typeof window !== "undefined") {
    const q = new URLSearchParams(window.location.search).get("theme");
    if (q === "dark" || q === "light") return q;
  }
  const stored = readStorage("bomcad.theme", ["light", "dark"] as const, "" as ThemeMode);
  if (stored === "dark" || stored === "light") return stored;
  if (typeof document !== "undefined") {
    const ds = document.documentElement.dataset.theme;
    if (ds === "dark" || ds === "light") return ds;
  }
  if (typeof window !== "undefined" && typeof window.matchMedia === "function") {
    try {
      if (window.matchMedia("(prefers-color-scheme: dark)").matches) return "dark";
    } catch {
      // ignore
    }
  }
  return "light";
}

function readInitialDensity(): DensityMode {
  if (typeof window !== "undefined") {
    const q = new URLSearchParams(window.location.search).get("density");
    if (q === "dense" || q === "comfortable") return q;
  }
  const stored = readStorage("bomcad.density", ["comfortable", "dense"] as const, "" as DensityMode);
  if (stored === "dense" || stored === "comfortable") return stored;
  if (typeof document !== "undefined") {
    const ds = document.documentElement.dataset.density;
    if (ds === "dense" || ds === "comfortable") return ds;
  }
  return "comfortable";
}

function readInitialTenant(): string {
  if (typeof window !== "undefined") {
    const params = new URLSearchParams(window.location.search);
    if (inBrowserSample) return initialSample(params).slug;
    const hashResolved = resolveRouteTarget(window.location.hash);
    if (hashResolved.tenant) return hashResolved.tenant;
    const q = params.get("tenant")?.trim();
    if (q) return q;
    const routeParam = params.get("route")?.trim();
    if (routeParam) {
      const routeResolved = resolveRouteTarget(routeParam);
      if (routeResolved.tenant) return routeResolved.tenant;
    }
    const pathResolved = resolveRouteTarget(window.location.pathname);
    if (pathResolved.tenant) return pathResolved.tenant;
  }
  try {
    return localStorage.getItem("bomcad.tenant") || DEMO_TENANTS[0].slug;
  } catch {
    return DEMO_TENANTS[0].slug;
  }
}

function readInitialNativeEmbed(): boolean {
  if (typeof window !== "undefined") {
    const q = new URLSearchParams(window.location.search).get("embed");
    if (q === "native") return true;
  }
  if (typeof document !== "undefined") {
    return document.documentElement.dataset.embed === "native";
  }
  return false;
}

/** The address the app opened with, before it writes its own pages into the address. */
let openingAddress: { search: string; hash: string } | null = null;

export function hasExplicitInitialRoute(): boolean {
  if (typeof window === "undefined") return false;
  const params = new URLSearchParams(openingAddress?.search ?? window.location.search);
  const hasHash = (openingAddress?.hash ?? window.location.hash).length > 1;
  if (findStudio(params.get("studio"))) return true;
  const hasRouteParam = Boolean(params.get("route")?.trim());
  const hasAreaParam = Boolean(params.get("area")?.trim());
  const hasDataRoute = Boolean(document.documentElement.dataset.route?.trim());
  const hasDataArea = Boolean(document.documentElement.dataset.area?.trim());
  const hasPathnameRoute = Boolean(resolveRouteTarget(window.location.pathname).destination);
  return (
    hasHash ||
    hasRouteParam ||
    hasAreaParam ||
    hasDataRoute ||
    hasDataArea ||
    hasPathnameRoute
  );
}

function computeAuthIdentity(
  identity: { user_id?: string; email?: string; display_name?: string } | null,
): string | null {
  if (!identity) return null;
  const key = (identity.user_id || identity.email || identity.display_name || "").trim().toLowerCase();
  return key.length > 0 ? key : null;
}

function readInitialNavigation(): {
  destination: DestinationId;
  tenant?: string;
  focusedProposalId: string | null;
  navHints?: Record<string, string>;
} {
  if (typeof window !== "undefined") {
    const params = new URLSearchParams(window.location.search);
    const areaHint = params.get("area") || document.documentElement.dataset.area || undefined;
    const explicitRoute =
      (window.location.hash.length > 1 ? window.location.hash : "") ||
      params.get("route") ||
      document.documentElement.dataset.route ||
      "";
    let resolved = explicitRoute ? resolveRouteTarget(explicitRoute, areaHint) : {};
    if (!resolved.destination && window.location.pathname && window.location.pathname !== "/") {
      const fromPathname = resolveRouteTarget(
        `${window.location.pathname}${window.location.search}`,
        areaHint,
      );
      if (fromPathname.destination) {
        resolved = fromPathname;
      }
    }
    if (!resolved.destination && areaHint) {
      resolved = resolveRouteTarget("", areaHint);
    }
    const start = requestedStart(params);
    if (!resolved.destination || (inBrowserSample && !samplePages.includes(resolved.destination))) {
      if (start) {
        resolved = inBrowserSample ? resolveRouteTarget(start.route) : { destination: start.page };
      } else if (inBrowserSample) {
        resolved = { destination: browserStart(params).pages[0] };
      }
    }
    if (resolved.destination) {
      const proposalFromQuery = params.get("proposal")?.trim() || null;
      const focusedProposalId =
        resolved.destination === "ops.review" ? (resolved.recordId ?? proposalFromQuery) : null;
      return {
        destination: resolved.destination,
        tenant: resolved.tenant || params.get("tenant")?.trim() || undefined,
        focusedProposalId,
        navHints: resolved.navHints,
      };
    }
  }
  return { destination: "books.overview", focusedProposalId: null };
}

export function AppStateProvider({ children }: { children: React.ReactNode }) {
  useState(() => {
    openingAddress = { search: window.location.search, hash: window.location.hash };
    return null;
  });
  const initialNavRef = useRef<ReturnType<typeof readInitialNavigation> | null>(null);
  if (initialNavRef.current === null) {
    const nav = readInitialNavigation();
    if (nav.navHints && (!nav.tenant || inBrowserSample)) queueNavHints(nav.navHints);
    initialNavRef.current = nav;
  }
  const [destination, setDestination] = useState<DestinationId>(
    () => initialNavRef.current!.destination,
  );
  const destinationRef = useRef<DestinationId>(destination);
  destinationRef.current = destination;
  const [lastDestByArea, setLastDestByArea] =
    useState<Record<BomcadArea, DestinationId>>(DEFAULT_BY_AREA);

  const [theme, setThemeState] = useState<ThemeMode>(readInitialTheme);
  const [density, setDensityState] = useState<DensityMode>(readInitialDensity);
  const [unitDisplay, setUnitDisplayState] = useState<UnitDisplayMode>(() =>
    readStorage("bomcad.units", ["dual", "in", "mm"] as const, "dual"),
  );

  const [isNativeEmbed] = useState<boolean>(readInitialNativeEmbed);
  // Contextual Mercury slide-over drawer starts closed on all viewports.
  const [inspectorOpen, setInspectorOpen] = useState<boolean>(false);
  const [sidebarOpen, setSidebarOpen] = useState<boolean>(() =>
    typeof window === "undefined" ? true : window.innerWidth >= 780,
  );
  const [commandPaletteOpen, setCommandPaletteOpen] = useState(false);
  const [createTenantOpen, setCreateTenantOpen] = useState(false);
  const [authModalOpen, setAuthModalOpen] = useState(false);
  const [agentConnectOpen, setAgentConnectOpen] = useState(false);
  const [needsSetup, setNeedsSetup] = useState(false);
  const [selectedPartId, setSelectedPartId] = useState<string | null>(null);
  const [selectedCadFileId, setSelectedCadFileId] = useState<string | null>(null);
  const [focusedProposalId, setFocusedProposalId] = useState<string | null>(
    () => initialNavRef.current!.focusedProposalId,
  );

  const [tenants, setTenants] = useState<TenantSummary[]>(() => inBrowserSample ? [initialSample(new URLSearchParams(window.location.search))] : DEMO_TENANTS);
  const [activeTenant, setActiveTenantState] = useState<string>(readInitialTenant);
  const activeTenantRef = useRef(activeTenant);
  activeTenantRef.current = activeTenant;
  const [isLiveServerConnected, setIsLiveServerConnected] = useState(false);
  const [authUser, setAuthUserState] = useState<{ email: string; display_name: string; localOwner: boolean } | null>(null);
  const owner = useRef("");
  const authIdentityRef = useRef<string | null>(null);
  const [authMemberships, setAuthMemberships] = useState<AuthTenantMembership[]>([]);
  const [defaultCapabilities, setDefaultCapabilities] = useState<CapabilityMap>(FULL_CAPABILITIES);
  const [inspected, setInspected] = useState<InspectedRecord | null>(null);
  const [toasts, setToasts] = useState<ToastItem[]>([]);
  const [hanaSandboxDeltas, setHanaSandboxDeltas] = useState<HanaSandboxDelta[]>([]);
  const [hanaCreditReleasedOrders, setHanaCreditReleasedOrders] = useState<string[]>([]);
  const [liveHanaMetaState, setLiveHanaMetaState] = useState<{
    tenant: string;
    meta: ActiveHanaMeta;
  } | null>(null);
  const [showAllWorkspaces, setShowAllWorkspacesState] = useState<boolean>(
    readShowAllWorkspacesPreference,
  );

  const activeTenantObj = useMemo(
    () => (activeTenant ? tenants.find((t) => t.slug === activeTenant) : undefined) ?? tenants[0],
    [tenants, activeTenant],
  );

  const activeCompany = useMemo(
    () => activeTenantObj?.companies?.[0] ?? "US01",
    [activeTenantObj],
  );

  const liveAuthenticated = useMemo(
    () =>
      isLiveServerConnected &&
      Boolean(authUser) &&
      Boolean(activeTenant) &&
      tenants.some((t) => t.slug === activeTenant),
    [isLiveServerConnected, authUser, activeTenant, tenants],
  );

  const activeTenantProfile = useMemo<BusinessProfile>(
    () => normalizeBusinessProfile(activeTenantObj?.business_profile),
    [activeTenantObj],
  );

  const resetSelectionAndInspector = useCallback(() => {
    setInspected(null);
    setInspectorOpen(false);
    setSelectedPartId(null);
    setSelectedCadFileId(null);
  }, []);

  const setAuthUser = useCallback(
    (nextUser: { email: string; display_name: string } | null) => {
      const nextIdentity = computeAuthIdentity(nextUser);
      if (!nextUser || nextIdentity !== authIdentityRef.current) {
        authIdentityRef.current = nextIdentity;
        resetSelectionAndInspector();
        setFocusedProposalId(null);
      }
      setAuthUserState(nextUser ? { ...nextUser, localOwner: false } : null);
    },
    [resetSelectionAndInspector],
  );

  const hydrateAuthSession = useCallback(
    (me: AuthMeResponse | null) => {
      owner.current = me ? pageOwner(me) : "";
      if (!me) {
        authIdentityRef.current = null;
        setAuthUserState(null);
        setAuthMemberships([]);
        setDefaultCapabilities(FULL_CAPABILITIES);
        resetSelectionAndInspector();
        setFocusedProposalId(null);
        return;
      }
      const email = me.email || me.user?.email || "";
      const displayName = (me.display_name ?? me.user?.display_name ?? "").trim();
      const nextIdentity = computeAuthIdentity({
        user_id: me.user_id || me.user?.user_id,
        email,
        display_name: displayName,
      });
      if (nextIdentity !== authIdentityRef.current) {
        authIdentityRef.current = nextIdentity;
        resetSelectionAndInspector();
        setFocusedProposalId(null);
      }
      setAuthUserState({
        email,
        display_name: displayName,
        localOwner: me.is_local_owner === true || (me.auth_mode ?? "").toLowerCase() === "local_single_owner",
      });
      const memberships = Array.isArray(me.memberships) ? me.memberships : [];
      setAuthMemberships(memberships);
      if (me.default_capabilities && typeof me.default_capabilities === "object") {
        setDefaultCapabilities(normalizeCapabilityMap(me.default_capabilities));
      } else if (me.is_agent) {
        setDefaultCapabilities(normalizeCapabilityMap({ is_agent: true, can_read_all: true, can_write_draft: true }));
      } else {
        // Default to owner capabilities when /auth/me omits memberships and default_capabilities.
        setDefaultCapabilities(FULL_CAPABILITIES);
      }
    },
    [resetSelectionAndInspector],
  );

  const activeMembership = useMemo(
    () => authMemberships.find((m) => m.tenant_slug === activeTenant),
    [authMemberships, activeTenant],
  );

  const activeRoles = useMemo<string[]>(
    () => (Array.isArray(activeMembership?.roles) ? activeMembership.roles : []),
    [activeMembership],
  );

  const capabilities = useMemo<CapabilityMap>(() => {
    if (!isLiveServerConnected || !authUser) {
      return FULL_CAPABILITIES;
    }
    if (activeMembership?.capabilities) {
      return normalizeCapabilityMap(activeMembership.capabilities);
    }
    return defaultCapabilities;
  }, [isLiveServerConnected, authUser, activeMembership, defaultCapabilities]);

  const setLiveHanaMetaForTenant = useCallback((tenant: string, meta: ActiveHanaMeta | null) => {
    setLiveHanaMetaState((prev) => {
      if (!meta || !meta.active) {
        if (!prev || prev.tenant !== tenant) return prev;
        return null;
      }
      if (
        prev &&
        prev.tenant === tenant &&
        prev.meta.active === meta.active &&
        prev.meta.sid === meta.sid &&
        prev.meta.mandt === meta.mandt &&
        prev.meta.piiMasked === meta.piiMasked &&
        prev.meta.asOfDate === meta.asOfDate &&
        prev.meta.tablesDiscovered === meta.tablesDiscovered &&
        prev.meta.tablesImported === meta.tablesImported
      ) {
        return prev;
      }
      return { tenant, meta };
    });
  }, []);

  const hanaMeta = useMemo<ActiveHanaMeta>(() => {
    const companies = activeTenantObj?.companies ?? [];
    if (isLiveServerConnected) {
      if (liveHanaMetaState && liveHanaMetaState.tenant === activeTenant && liveHanaMetaState.meta.active) {
        return liveHanaMetaState.meta;
      }
      return buildInactiveHanaMeta(companies);
    }
    if (isHanaSandboxTenant(activeTenant)) {
      return {
        active: true,
        sid: BKQ_COVERAGE_SUMMARY.sid,
        sourceSystem: BKQ_COVERAGE_SUMMARY.sid,
        mandt: BKQ_COVERAGE_SUMMARY.mandt,
        schema: BKQ_COVERAGE_SUMMARY.schema,
        piiMasked: BKQ_COVERAGE_SUMMARY.piiMasked,
        asOfDate: BKQ_COVERAGE_SUMMARY.asOfDate,
        companies: companies.length > 0 ? companies : ["1000", "2000", "3000"],
        plants: ["1010", "2010", "3010"],
        tablesDiscovered: BKQ_COVERAGE_SUMMARY.tablesDiscovered,
        tablesImported: BKQ_COVERAGE_SUMMARY.tablesMapped,
      };
    }
    return buildInactiveHanaMeta(companies);
  }, [activeTenant, activeTenantObj, isLiveServerConnected, liveHanaMetaState]);

  const setShowAllWorkspaces = useCallback((showAll: boolean) => {
    setShowAllWorkspacesState(showAll);
    writeShowAllWorkspacesPreference(showAll);
  }, []);

  const area = useMemo<BomcadArea>(() => {
    const found = DESTINATIONS.find((d) => d.id === destination);
    return found?.area ?? "engineering";
  }, [destination]);
  const areaRef = useRef<BomcadArea>(area);
  areaRef.current = area;

  const setTheme = useCallback((next: ThemeMode) => {
    setThemeState(next);
    try {
      localStorage.setItem("bomcad.theme", next);
    } catch {
      // ignore
    }
  }, []);

  const setDensity = useCallback((next: DensityMode) => {
    setDensityState(next);
    try {
      localStorage.setItem("bomcad.density", next);
    } catch {
      // ignore
    }
  }, []);

  const setUnitDisplay = useCallback((next: UnitDisplayMode) => {
    setUnitDisplayState(next);
    try {
      localStorage.setItem("bomcad.units", next);
    } catch {
      // ignore
    }
  }, []);

  const setActiveTenant = useCallback(
    (slug: string) => {
      if (activeTenantRef.current !== slug) {
        activeTenantRef.current = slug;
        resetSelectionAndInspector();
        setFocusedProposalId(null);
        setToasts([]);
      }
      setActiveTenantState(slug);
      try {
        if (inBrowserSample) return;
        if (slug) localStorage.setItem("bomcad.tenant", slug);
        else localStorage.removeItem("bomcad.tenant");
      } catch {
        // ignore
      }
    },
    [resetSelectionAndInspector],
  );

  useEffect(() => {
    document.documentElement.dataset.theme = theme;
  }, [theme]);

  useEffect(() => {
    document.documentElement.dataset.density = density;
  }, [density]);

  useEffect(() => {
    if (isNativeEmbed) {
      document.documentElement.dataset.embed = "native";
    }
  }, [isNativeEmbed]);

  // Collapse sidebar cleanly when crossing mobile breakpoint without reopening the slide-over inspector.
  useEffect(() => {
    if (typeof window === "undefined") return;
    let prevWidth = window.innerWidth;
    const onResize = () => {
      const nextWidth = window.innerWidth;
      if (prevWidth >= 780 && nextWidth < 780) {
        setSidebarOpen(false);
      } else if (prevWidth < 780 && nextWidth >= 780) {
        setSidebarOpen(true);
      }
      prevWidth = nextWidth;
    };
    window.addEventListener("resize", onResize);
    return () => window.removeEventListener("resize", onResize);
  }, []);

  const toastTimers = useRef(new Map<string, number>());
  useEffect(() => {
    const timers = toastTimers.current;
    return () => {
      timers.forEach(timer => window.clearTimeout(timer));
      timers.clear();
    };
  }, []);
  const dismissToast = useCallback((id: string) => {
    window.clearTimeout(toastTimers.current.get(id));
    toastTimers.current.delete(id);
    setToasts((prev) => prev.filter((t) => t.id !== id));
  }, []);

  const pushToast = useCallback(
    (toast: Omit<ToastItem, "id">) => {
      const id = `toast-${Date.now()}-${Math.random().toString(36).slice(2, 6)}`;
      setToasts((prev) => [...prev.slice(-2), { ...toast, id }]);
      const durationMs = toast.tone === "error" ? 7500 : 4500;
      toastTimers.current.set(id, window.setTimeout(() => dismissToast(id), durationMs));
    },
    [dismissToast],
  );

  const unavailableCompany = useCallback(() => {
    resetSelectionAndInspector();
    pushToast({ tone: "warn", title: "The company in this link isn’t available" });
  }, [resetSelectionAndInspector, pushToast]);

  const applyRouteContext = useCallback((company?: string, hints?: Record<string, string>) => {
    if (company && liveAuthenticated && !tenants.some(t => t.slug === company)) {
      unavailableCompany();
      return false;
    }
    if (company && company !== activeTenantRef.current) setActiveTenant(company);
    if (hints) {
      if (activeTenantRef.current !== activeTenant) queueNavHints(hints);
      else emitNavHints(hints);
    }
    return true;
  }, [activeTenant, liveAuthenticated, tenants, unavailableCompany, setActiveTenant]);

  const navigate = useCallback(
    (target: DestinationId | (string & {}), opts?: { preserveInspector?: boolean }) => {
      const directMeta = DESTINATIONS.find((d) => d.id === target);
      let nextDest: DestinationId;
      if (directMeta) {
        nextDest = directMeta.id;
      } else {
        const resolved = resolveRouteTarget(target);
        if (!applyRouteContext(inBrowserSample ? undefined : resolved.tenant, resolved.navHints)) return;
        if (!resolved.destination) return;
        nextDest = resolved.destination;
      }

      if (inBrowserSample) {
        if (!samplePages.includes(nextDest)) {
          pushToast({ tone: "info", title: "Available in the full app", detail: "Download Bomcad or start a hosted company to use this tool." });
          return;
        }
        const studio = studioFor(nextDest);
        if (studio) {
          const address = new URL(window.location.href);
          const project = nextDest === "work.issues" ? peekNavHint("bomcad.issues.focusProjectKey") : undefined;
          const linked = resolveRouteTarget(address.hash).destination === nextDest;
          const source = linked ? linkedSample(nextDest, address.searchParams) : activeTenantRef.current;
          const sample = sampleAt(nextDest, source, project);
          if (activeTenantRef.current !== sample.slug) {
            setTenants([sample]);
            setActiveTenant(sample.slug);
          }
        }
      }

      const prevDest = destinationRef.current;
      const prevArea = areaRef.current;
      const meta = DESTINATIONS.find((d) => d.id === nextDest);
      const nextArea = meta?.area ?? prevArea;
      const isAreaChange = nextArea !== prevArea;
      const isDestChange = nextDest !== prevDest;

      destinationRef.current = nextDest;
      areaRef.current = nextArea;
      setDestination(nextDest);

      const keepInspector = Boolean(opts?.preserveInspector) && !isAreaChange;
      if (!keepInspector) {
        setInspected(null);
        setInspectorOpen(false);
      }
      if (isAreaChange || (isDestChange && nextArea !== "engineering")) {
        setSelectedPartId(null);
        setSelectedCadFileId(null);
      }
      if (nextDest !== "ops.review") {
        setFocusedProposalId(null);
      }
      setToasts([]);
      if (meta) {
        setLastDestByArea((prev) => ({ ...prev, [meta.area]: nextDest }));
      }
    },
    [applyRouteContext, setActiveTenant, pushToast],
  );

  const switchCompany = useCallback((slug: string) => {
    const company = tenants.find(t => t.slug === slug);
    if (!company || activeTenantRef.current === slug) return;
    if (!liveAuthenticated) {
      setActiveTenant(slug);
      return;
    }
    const next = resolveRouteTarget(returnPage(company, owner.current));
    applyRouteContext(slug, next.navHints);
    if (next.destination) navigate(next.destination);
  }, [tenants, navigate, setActiveTenant, applyRouteContext, liveAuthenticated]);

  const setArea = useCallback(
    (nextArea: BomcadArea) => {
      const target = lastDestByArea[nextArea] ?? DEFAULT_BY_AREA[nextArea];
      navigate(target);
    },
    [lastDestByArea, navigate],
  );

  const inspect = useCallback((record: InspectedRecord) => {
    setInspected(record);
    setInspectorOpen(true);
  }, []);

  const clearInspected = useCallback(() => {
    setInspected(null);
    setInspectorOpen(false);
  }, []);

  const reportApiError = useCallback(
    (actionLabel: string, err: unknown) => {
      pushToast({ tone: "error", title: `${actionLabel} failed`, detail: formatApiError(err).message });
    },
    [pushToast],
  );

  const reportLoadError = useCallback(
    (what: string, err: unknown) => {
      pushToast({ tone: "error", title: `Couldn't load ${what}`, detail: formatApiError(err).message });
    },
    [pushToast],
  );

  const simulateHanaOrderReleasePreview = useCallback((orderId: string, detail?: string) => {
    setHanaCreditReleasedOrders((prev) => (prev.includes(orderId) ? prev : [...prev, orderId]));
    setHanaSandboxDeltas((prev) => {
      if (prev.some((d) => d.recordId === orderId && d.action === "simulate_credit_release")) {
        return prev;
      }
      return [
        ...prev,
        {
          id: `delta-credit-${orderId}`,
          entity: "SalesOrder",
          recordId: orderId,
          action: "simulate_credit_release",
          detail:
            detail ??
            `Released the credit hold on sales order ${orderId} here; SAP is unchanged.`,
          timestamp: "2026-06-15 10:42",
        },
      ];
    });
  }, []);

  const resetHanaSandboxPreview = useCallback(() => {
    setHanaSandboxDeltas([]);
    setHanaCreditReleasedOrders([]);
  }, []);

  const handleDeepLink = useCallback(
    (rawUrl: string) => {
      const trimmed = rawUrl.trim();
      let parsed = parseBomcadDeepLink(trimmed);
      if (!parsed) {
        if (/^https?:\/\//i.test(trimmed)) {
          try {
            const url = new URL(trimmed);
            const areaHint = url.searchParams.get("area");
            let resolved =
              url.hash.length > 1 ? resolveRouteTarget(url.hash, areaHint) : {};
            if (!resolved.destination && url.pathname && url.pathname !== "/") {
              const fromPath = resolveRouteTarget(`${url.pathname}${url.search}`, areaHint);
              if (fromPath.destination || fromPath.tenant || fromPath.navHints) {
                resolved = fromPath;
              }
            }
            if (resolved.destination || resolved.tenant || resolved.navHints) {
              parsed = resolved;
            }
          } catch {
            return;
          }
        } else if (trimmed.startsWith("/") || trimmed.startsWith("#")) {
          const resolved = resolveRouteTarget(trimmed);
          if (resolved.destination || resolved.tenant || resolved.navHints) {
            parsed = resolved;
          }
        }
      }
      if (!parsed) return;
      if (!applyRouteContext(parsed.tenant, parsed.navHints)) return;
      if (parsed.destination) {
        navigate(parsed.destination);
      }
      if (parsed.destination === "ops.review" && parsed.recordId) {
        setFocusedProposalId(parsed.recordId);
      }
      if (parsed.recordId && parsed.destination !== "books.banking") {
        const page = DESTINATIONS.find((d) => d.id === parsed.destination);
        const company = parsed.tenant ? tenants.find((t) => t.slug === parsed.tenant) : undefined;
        inspect({
          id: parsed.recordId,
          kind: parsed.destination === "ops.review" ? "Request" : "Record",
          area: parsed.area ?? "operations",
          title: parsed.recordId,
          deepLink: trimmed,
          sections: [
            {
              title: "Opened from a link",
              items: [
                ...(company ? [{ label: "Company", value: company.legal_name || company.slug }] : []),
                ...(page ? [{ label: "Page", value: page.label }] : []),
                { label: "Record", value: parsed.recordId, mono: true },
              ],
            },
          ],
        });
      }
    },
    [inspect, navigate, applyRouteContext, tenants],
  );

  const applyExternalRoute = useCallback(
    (detail: ExternalRouteDetail) => {
      if (!detail || typeof detail !== "object") return;
      if (detail.theme === "dark" || detail.theme === "light") {
        setTheme(detail.theme);
      }
      if (detail.density === "dense" || detail.density === "comfortable") {
        setDensity(detail.density);
      }
      if (detail.deepLink) {
        handleDeepLink(detail.deepLink);
        return;
      }
      const resolved = resolveRouteTarget(detail.route, detail.area);
      if (!applyRouteContext(detail.tenant?.trim() || resolved.tenant, resolved.navHints)) return;
      if (resolved.destination) {
        navigate(resolved.destination);
      }
      if (resolved.destination === "ops.review" && resolved.recordId) {
        setFocusedProposalId(resolved.recordId);
      }
    },
    [handleDeepLink, navigate, applyRouteContext, setDensity, setTheme],
  );

  const replayedInitialHintsRef = useRef(false);
  useEffect(() => {
    const initial = initialNavRef.current;
    if (!liveAuthenticated || replayedInitialHintsRef.current || !initial?.navHints) return;
    replayedInitialHintsRef.current = true;
    if (initial.tenant && initial.tenant !== activeTenantRef.current) {
      unavailableCompany();
    } else if (destinationRef.current === initial.destination) {
      emitNavHints(initial.navHints);
    }
  }, [liveAuthenticated, unavailableCompany]);

  // The address follows the page and the company, so a reload keeps a person where they were and
  // Back returns them to the page before. Pages the app opens by itself replace the address.
  useEffect(() => {
    if (!liveAuthenticated || inBrowserSample) return;
    rememberPage(owner.current, activeTenant, destination);
    const save = (event: Event) => {
      const { tenant, hash } = (event as CustomEvent<{ tenant: string; hash: string }>).detail;
      if (tenant === activeTenant) rememberPage(owner.current, tenant, destination, hash);
    };
    window.addEventListener(PAGE_ADDRESS, save);
    return () => window.removeEventListener(PAGE_ADDRESS, save);
  }, [liveAuthenticated, activeTenant, authUser?.email, destination]);

  const writtenDestinationRef = useRef<DestinationId | null>(null);
  // Include a requested record in the first history entry, before the page consumes its navigation hint.
  useLayoutEffect(() => {
    const params = new URLSearchParams(window.location.search);
    const previousCompany = params.get("tenant");
    if (inBrowserSample) {
      params.set("studio", studioFor(destination)?.id ?? "bom");
      if (activeTenant && sampleAt(destination).slug !== activeTenant) params.set("sample", activeTenant);
      else params.delete("sample");
      if (requestedStart(params)?.page !== destination) params.delete("start");
      params.delete("tenant");
    } else if (activeTenant) params.set("tenant", activeTenant);
    else params.delete("tenant");
    const query = params.toString();
    const current = window.location.hash;
    const detail = resolveRouteTarget(current);
    const keepDetail = detail.destination === destination && !detail.tenant && !current.includes("access=")
      && (inBrowserSample || !previousCompany || previousCompany === activeTenant);
    const first = inBrowserSample && writtenDestinationRef.current === null ? requestedStart(params) : undefined;
    const address = first?.page === destination ? "#" + first.route : addressOf(destination, peekNavHint);
    const url = window.location.pathname + (query ? "?" + query : "") + (keepDetail ? current : address);
    if (url === `${window.location.pathname}${window.location.search}${window.location.hash}`) {
      writtenDestinationRef.current = destination;
      return;
    }
    const companyChanged = !inBrowserSample && previousCompany && activeTenant && previousCompany !== activeTenant;
    const personMoved = (isLiveServerConnected || inBrowserSample) && writtenDestinationRef.current !== null
      && (writtenDestinationRef.current !== destination || companyChanged);
    if (personMoved) window.history.pushState(null, "", url);
    else window.history.replaceState(null, "", url);
    writtenDestinationRef.current = destination;
  }, [destination, activeTenant, isLiveServerConnected]);

  const traversed = useRef("");

  // Synchronize native Mac Bomcad.app events (`bomcad:route`, `bomcad:display`), URL `hashchange`,
  // browser `popstate`, and desktop `"bomcad://deep-link"` events into React navigation & display state.
  useEffect(() => {
    const onNativeRoute = (ev: Event) => {
      const detail = (ev as CustomEvent<ExternalRouteDetail>).detail;
      if (detail) applyExternalRoute(detail);
    };

    const onNativeDisplay = (ev: Event) => {
      const detail = (ev as CustomEvent<{ theme?: string; density?: string }>).detail;
      if (!detail) return;
      if (detail.theme === "dark" || detail.theme === "light") {
        setTheme(detail.theme);
      }
      if (detail.density === "dense" || detail.density === "comfortable") {
        setDensity(detail.density);
      }
    };

    const followAddress = () => {
      const { hash, pathname, search, searchParams } = new URL(window.location.href);
      if (hash.length <= 1 && (!pathname || pathname === "/")) return;
      const route = hash.length > 1 ? hash : pathname + search;
      const area = searchParams.get("area") || document.documentElement.dataset.area;
      const resolved = resolveRouteTarget(route, area);
      const company = resolved.tenant ?? searchParams.get("tenant");
      if (!applyRouteContext(inBrowserSample ? undefined : company ?? undefined, resolved.navHints)) return;
      if (resolved.destination) {
        navigate(resolved.destination);
      }
      if (resolved.destination === "ops.review" && resolved.recordId) {
        setFocusedProposalId(resolved.recordId);
      }
    };

    // A single history traversal can fire both events, including when only the company changes.
    const onPopState = () => {
      traversed.current = window.location.href;
      followAddress();
    };
    const onHashChange = (event: HashChangeEvent) => {
      if (event.newURL !== traversed.current) followAddress();
      traversed.current = "";
    };

    const onWindowDeepLink = (ev: Event) => {
      const detail = (ev as CustomEvent<string | { url?: string }>).detail;
      const url = typeof detail === "string" ? detail : detail?.url;
      if (url) handleDeepLink(url);
    };

    window.addEventListener("bomcad:route", onNativeRoute);
    window.addEventListener("bomcad:display", onNativeDisplay);
    window.addEventListener("hashchange", onHashChange);
    window.addEventListener("popstate", onPopState);
    window.addEventListener("bomcad:deep-link", onWindowDeepLink);

    let unlistenTauri: (() => void) | null = null;
    let active = true;
    void listenTauriEvent<string>("bomcad://deep-link", (url) => {
      if (active && typeof url === "string") {
        handleDeepLink(url);
      }
    })
      .then((unlisten) => {
        if (!active) {
          unlisten?.();
        } else {
          unlistenTauri = unlisten;
        }
      })
      .catch(() => {
        // Not running in Tauri runtime.
      });

    return () => {
      active = false;
      window.removeEventListener("bomcad:route", onNativeRoute);
      window.removeEventListener("bomcad:display", onNativeDisplay);
      window.removeEventListener("hashchange", onHashChange);
      window.removeEventListener("popstate", onPopState);
      window.removeEventListener("bomcad:deep-link", onWindowDeepLink);
      unlistenTauri?.();
    };
  }, [applyExternalRoute, handleDeepLink, navigate, applyRouteContext, setDensity, setTheme]);

  // Global keyboard shortcuts matching app/DESIGN.md + Escape closes slide-over drawer
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (
        e.key === "Escape" &&
        inspectorOpen &&
        !commandPaletteOpen &&
        !createTenantOpen &&
        !authModalOpen &&
        !agentConnectOpen
      ) {
        setInspectorOpen(false);
        return;
      }
      const isCmd = e.metaKey || e.ctrlKey;
      // ⌘K — Command Palette
      if (isCmd && !e.shiftKey && !e.altKey && e.key.toLowerCase() === "k") {
        e.preventDefault();
        setCommandPaletteOpen((open) => !open);
        return;
      }
      // ⌃⌘1 / ⌃⌘2 / ⌃⌘3 — Area Switcher
      if (e.ctrlKey && e.metaKey && !e.altKey) {
        if (e.key === "1") {
          e.preventDefault();
          setArea("engineering");
          return;
        }
        if (e.key === "2") {
          e.preventDefault();
          setArea("operations");
          return;
        }
        if (e.key === "3") {
          e.preventDefault();
          setArea("books");
          return;
        }
        if (e.key.toLowerCase() === "s") {
          e.preventDefault();
          setSidebarOpen((v) => !v);
          return;
        }
      }
      // ⌥⌘I — Toggle Properties Inspector
      if (e.altKey && e.metaKey && e.key.toLowerCase() === "i") {
        e.preventDefault();
        setInspectorOpen((v) => !v);
        return;
      }
      // ⌥⌘1..5 — Engineering Destinations
      if (e.altKey && e.metaKey) {
        const engKeys: Record<string, DestinationId> = {
          "1": "eng.parts",
          "2": "eng.cnc",
          "3": "eng.materials",
          "4": "eng.fit",
          "5": "eng.eco",
        };
        if (engKeys[e.key]) {
          e.preventDefault();
          navigate(engKeys[e.key]);
        }
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [
    agentConnectOpen,
    authModalOpen,
    commandPaletteOpen,
    createTenantOpen,
    inspectorOpen,
    navigate,
    setArea,
  ]);

  const value = useMemo<AppStateContextValue>(
    () => ({
      area,
      destination,
      setArea,
      navigate,
      applyExternalRoute,
      handleDeepLink,
      theme,
      setTheme,
      density,
      setDensity,
      unitDisplay,
      setUnitDisplay,
      inspectorOpen,
      setInspectorOpen,
      sidebarOpen,
      setSidebarOpen,
      commandPaletteOpen,
      setCommandPaletteOpen,
      createTenantOpen,
      setCreateTenantOpen,
      authModalOpen,
      setAuthModalOpen,
      agentConnectOpen,
      setAgentConnectOpen,
      needsSetup,
      setNeedsSetup,
      selectedPartId,
      setSelectedPartId,
      selectedCadFileId,
      setSelectedCadFileId,
      focusedProposalId,
      setFocusedProposalId,
      liveAuthenticated,
      isNativeEmbed,
      tenants,
      setTenants,
      activeTenant,
      activeCompany,
      activeTenantObj,
      activeTenantProfile,
      setActiveTenant,
      switchCompany,
      hanaMeta,
      setLiveHanaMetaForTenant,
      showAllWorkspaces,
      setShowAllWorkspaces,
      isLiveServerConnected,
      setIsLiveServerConnected,
      backendLive: isLiveServerConnected,
      setBackendLive: setIsLiveServerConnected,
      authUser,
      setAuthUser,
      hydrateAuthSession,
      activeRoles,
      capabilities,
      inspected,
      inspect,
      clearInspected,
      toasts,
      pushToast,
      reportApiError,
      reportLoadError,
      dismissToast,
      hanaSandboxDeltas,
      hanaCreditReleasedOrders,
      simulateHanaOrderReleasePreview,
      resetHanaSandboxPreview,
    }),
    [
      area,
      destination,
      setArea,
      navigate,
      applyExternalRoute,
      handleDeepLink,
      theme,
      setTheme,
      density,
      setDensity,
      unitDisplay,
      setUnitDisplay,
      inspectorOpen,
      sidebarOpen,
      commandPaletteOpen,
      createTenantOpen,
      authModalOpen,
      agentConnectOpen,
      needsSetup,
      selectedPartId,
      selectedCadFileId,
      focusedProposalId,
      liveAuthenticated,
      isNativeEmbed,
      tenants,
      activeTenant,
      activeCompany,
      activeTenantObj,
      activeTenantProfile,
      setActiveTenant,
      switchCompany,
      hanaMeta,
      setLiveHanaMetaForTenant,
      showAllWorkspaces,
      setShowAllWorkspaces,
      isLiveServerConnected,
      authUser,
      setAuthUser,
      hydrateAuthSession,
      activeRoles,
      capabilities,
      inspected,
      inspect,
      clearInspected,
      toasts,
      pushToast,
      reportApiError,
      reportLoadError,
      dismissToast,
      hanaSandboxDeltas,
      hanaCreditReleasedOrders,
      simulateHanaOrderReleasePreview,
      resetHanaSandboxPreview,
    ],
  );

  return <AppStateContext.Provider value={value}>{children}</AppStateContext.Provider>;
}

export function useAppState(): AppStateContextValue {
  const ctx = useContext(AppStateContext);
  if (!ctx) throw new Error("useAppState must be used inside AppStateProvider");
  return ctx;
}

export function useCapabilities(): CapabilityMap {
  return useAppState().capabilities;
}
