import React, { createContext, useCallback, useContext, useEffect, useMemo, useState } from "react";
import {
  DESTINATIONS,
  type BomcadArea,
  type DensityMode,
  type DestinationId,
  type InspectedRecord,
  type TenantSummary,
  type ThemeMode,
  type UnitDisplayMode,
} from "../types/domain";
import { DEMO_TENANTS } from "../data/demoWorkspace";

export interface ToastItem {
  id: string;
  tone: "ok" | "warn" | "error" | "info";
  title: string;
  detail?: string;
}

interface AppStateContextValue {
  area: BomcadArea;
  destination: DestinationId;
  setArea: (area: BomcadArea) => void;
  navigate: (destination: DestinationId) => void;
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
  tenants: TenantSummary[];
  setTenants: React.Dispatch<React.SetStateAction<TenantSummary[]>>;
  activeTenant: string;
  setActiveTenant: (slug: string) => void;
  backendLive: boolean;
  setBackendLive: (live: boolean) => void;
  authUser: { email: string; display_name: string } | null;
  setAuthUser: (user: { email: string; display_name: string } | null) => void;
  inspected: InspectedRecord | null;
  inspect: (record: InspectedRecord) => void;
  toasts: ToastItem[];
  pushToast: (toast: Omit<ToastItem, "id">) => void;
  dismissToast: (id: string) => void;
}

const AppStateContext = createContext<AppStateContextValue | null>(null);

const DEFAULT_DEST_BY_AREA: Record<BomcadArea, DestinationId> = {
  engineering: "eng.parts",
  operations: "ops.overview",
  books: "books.overview",
};

function readStorage<T extends string>(key: string, allowed: readonly T[], fallback: T): T {
  try {
    const val = localStorage.getItem(key) as T | null;
    if (val && allowed.includes(val)) return val;
  } catch {
    // ignore
  }
  return fallback;
}

export function AppStateProvider({ children }: { children: React.ReactNode }) {
  const [destination, setDestination] = useState<DestinationId>("books.reports");
  const [lastDestByArea, setLastDestByArea] =
    useState<Record<BomcadArea, DestinationId>>(DEFAULT_DEST_BY_AREA);

  const [theme, setThemeState] = useState<ThemeMode>(() =>
    readStorage("bomcad.theme", ["light", "dark"] as const, "light"),
  );
  const [density, setDensityState] = useState<DensityMode>(() =>
    readStorage("bomcad.density", ["comfortable", "dense"] as const, "comfortable"),
  );
  const [unitDisplay, setUnitDisplayState] = useState<UnitDisplayMode>(() =>
    readStorage("bomcad.units", ["dual", "in", "mm"] as const, "dual"),
  );

  const [inspectorOpen, setInspectorOpen] = useState<boolean>(() =>
    typeof window === "undefined" ? true : window.innerWidth >= 1024,
  );
  const [sidebarOpen, setSidebarOpen] = useState<boolean>(() =>
    typeof window === "undefined" ? true : window.innerWidth >= 780,
  );
  const [commandPaletteOpen, setCommandPaletteOpen] = useState(false);
  const [createTenantOpen, setCreateTenantOpen] = useState(false);
  const [authModalOpen, setAuthModalOpen] = useState(false);

  const [tenants, setTenants] = useState<TenantSummary[]>(DEMO_TENANTS);
  const [activeTenant, setActiveTenantState] = useState<string>(() => {
    try {
      return localStorage.getItem("bomcad.tenant") || DEMO_TENANTS[0].slug;
    } catch {
      return DEMO_TENANTS[0].slug;
    }
  });
  const [backendLive, setBackendLive] = useState(false);
  const [authUser, setAuthUser] = useState<{ email: string; display_name: string } | null>(null);
  const [inspected, setInspected] = useState<InspectedRecord | null>(null);
  const [toasts, setToasts] = useState<ToastItem[]>([]);

  const area = useMemo<BomcadArea>(() => {
    const found = DESTINATIONS.find((d) => d.id === destination);
    return found?.area ?? "engineering";
  }, [destination]);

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

  const setActiveTenant = useCallback((slug: string) => {
    setActiveTenantState(slug);
    try {
      localStorage.setItem("bomcad.tenant", slug);
    } catch {
      // ignore
    }
  }, []);

  useEffect(() => {
    document.documentElement.dataset.theme = theme;
  }, [theme]);

  useEffect(() => {
    document.documentElement.dataset.density = density;
  }, [density]);

  const navigate = useCallback((nextDest: DestinationId) => {
    setDestination(nextDest);
    const meta = DESTINATIONS.find((d) => d.id === nextDest);
    if (meta) {
      setLastDestByArea((prev) => ({ ...prev, [meta.area]: nextDest }));
    }
  }, []);

  const setArea = useCallback(
    (nextArea: BomcadArea) => {
      const target = lastDestByArea[nextArea] ?? DEFAULT_DEST_BY_AREA[nextArea];
      setDestination(target);
    },
    [lastDestByArea],
  );

  const inspect = useCallback((record: InspectedRecord) => {
    setInspected(record);
  }, []);

  const dismissToast = useCallback((id: string) => {
    setToasts((prev) => prev.filter((t) => t.id !== id));
  }, []);

  const pushToast = useCallback(
    (toast: Omit<ToastItem, "id">) => {
      const id = `toast-${Date.now()}-${Math.random().toString(36).slice(2, 6)}`;
      setToasts((prev) => [...prev.slice(-3), { ...toast, id }]);
      window.setTimeout(() => dismissToast(id), 4500);
    },
    [dismissToast],
  );

  // Global keyboard shortcuts matching app/DESIGN.md
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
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
  }, [navigate, setArea]);

  const value = useMemo<AppStateContextValue>(
    () => ({
      area,
      destination,
      setArea,
      navigate,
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
      tenants,
      setTenants,
      activeTenant,
      setActiveTenant,
      backendLive,
      setBackendLive,
      authUser,
      setAuthUser,
      inspected,
      inspect,
      toasts,
      pushToast,
      dismissToast,
    }),
    [
      area,
      destination,
      setArea,
      navigate,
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
      tenants,
      activeTenant,
      setActiveTenant,
      backendLive,
      authUser,
      inspected,
      inspect,
      toasts,
      pushToast,
      dismissToast,
    ],
  );

  return <AppStateContext.Provider value={value}>{children}</AppStateContext.Provider>;
}

export function useAppState(): AppStateContextValue {
  const ctx = useContext(AppStateContext);
  if (!ctx) throw new Error("useAppState must be used inside AppStateProvider");
  return ctx;
}
