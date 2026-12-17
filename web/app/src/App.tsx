import { invitation } from "./lib/invitation";
import { lazy, Suspense, useEffect, useState, type ComponentType } from "react";
import { useQuery } from "@tanstack/react-query";
import {
  bomcadApi,
  forgetLoopbackSession,
  hadLoopbackSession,
  prepareLocalSession,
} from "./api/client";
import { useTenantEventStream } from "./api/sse";
import { useQueryErrorToast } from "./api/useQueryErrorToast";
import { AgentConnectModal } from "./components/AgentConnectModal";
import { AuthModal } from "./components/AuthModal";
import { BackupRestoreModal } from "./components/BackupRestoreModal";
import { BottomDock } from "./components/BottomDock";
import { CommandPalette } from "./components/CommandPalette";
import { CreateTenantModal } from "./components/CreateTenantModal";
import { PropertiesInspector } from "./components/PropertiesInspector";
import { Sidebar } from "./components/Sidebar";
import { ToastStack } from "./components/ToastStack";
import { Topbar } from "./components/Topbar";
import { WelcomeSetupView } from "./components/WelcomeSetupView";
import { CncGcodeView } from "./areas/engineering/CncGcodeView";
import { MaterialsBomView } from "./areas/engineering/MaterialsBomView";
import { FitChecksView } from "./areas/engineering/FitChecksView";
import { OpsOverviewView } from "./areas/operations/OpsOverviewView";
import { PendingReviewView } from "./areas/operations/PendingReviewView";
import { InventoryRemnantsView } from "./areas/operations/InventoryRemnantsView";
import { EscalationsView } from "./areas/operations/EscalationsView";
import { inBrowserSample } from "./lib/browserSample";
import { JobsView } from "./areas/issues/JobsView";
import { ProjectsView } from "./areas/issues/ProjectsView";
import { IssuesView } from "./areas/issues/IssuesView";
import { BooksOverviewView } from "./areas/books/BooksOverviewView";
import { MoneyInView } from "./areas/books/MoneyInView";
import { MoneyOutView } from "./areas/books/MoneyOutView";
import { BankingReconView } from "./areas/books/BankingReconView";
import { ReportsCpaView } from "./areas/books/ReportsCpaView";
import { AssetsLoansTaxView } from "./areas/books/AssetsLoansTaxView";
import { returnPage } from "./lib/returnPage";
import { useOfflineSync } from "./offline/useOfflineSync";
import {
  AppStateProvider,
  buildHanaMetaFromCoverage,
  hasExplicitInitialRoute,
  useAppState,
} from "./state/AppStateContext";
import type { TenantSummary } from "./types/domain";

const HANA_PROBE_IGNORE_STATUSES = [404, 401];
const workspaceLoads: (() => Promise<unknown>)[] = [];

function PageUnavailable() {
  return (
    <div className="card-body">
      <p role="alert">Couldn’t open this page.</p>
      <button type="button" className="btn" onClick={() => window.location.reload()}>Reload Bomcad</button>
    </div>
  );
}

function page<Props extends object, Name extends string>(
  load: () => Promise<Record<Name, ComponentType<Props>>>,
  name: Name,
) {
  workspaceLoads.push(load);
  return lazy<ComponentType<Props>>(() => load().then(
    (module) => ({ default: module[name] }),
    () => ({ default: PageUnavailable }),
  ));
}

export function cacheWorkspacePages() {
  return Promise.allSettled(workspaceLoads.map((load) => load()));
}

const PartsStageView = page(() => import("./areas/engineering/PartsStageView"), "PartsStageView");
const ChangesEcoView = page(() => import("./areas/engineering/ChangesEcoView"), "ChangesEcoView");
const PlanningApsView = page(() => import("./areas/operations/PlanningApsView"), "PlanningApsView");
const ShopFloorMesView = page(() => import("./areas/operations/ShopFloorMesView"), "ShopFloorMesView");
const QualityCertsView = page(() => import("./areas/operations/QualityCertsView"), "QualityCertsView");
const SalesCpqView = page(() => import("./areas/operations/SalesCpqView"), "SalesCpqView");
const MasterDataView = page(() => import("./areas/operations/MasterDataView"), "MasterDataView");
const IntegrationsImportView = page(() => import("./areas/operations/IntegrationsImportView"), "IntegrationsImportView");
const ReceiveWork = lazy(() => import("./receive/ReceiveWork").then(module => ({ default: module.ReceiveWork })));

function WorkspaceShell() {
  const {
    destination,
    navigate,
    sidebarOpen,
    setSidebarOpen,
    inspectorOpen,
    setInspectorOpen,
    tenants,
    activeTenant,
    activeTenantObj,
    setTenants,
    setActiveTenant,
    setLiveHanaMetaForTenant,
    isLiveServerConnected,
    setIsLiveServerConnected,
    liveAuthenticated,
    setNeedsSetup,
    authUser,
    hydrateAuthSession,
    handleDeepLink,
    pushToast,
  } = useAppState();

  const [backupRestoreOpen, setBackupRestoreOpen] = useState(false);
  const [openingWorkspace, setOpeningWorkspace] = useState(
    () => !inBrowserSample && Boolean(new URLSearchParams(window.location.search).get("route")?.trim()),
  );
  const [viewportWidth, setViewportWidth] = useState<number>(() =>
    typeof window === "undefined" ? 1280 : window.innerWidth,
  );

  useEffect(() => {
    if (typeof window === "undefined") return;
    const onResize = () => setViewportWidth(window.innerWidth);
    window.addEventListener("resize", onResize);
    return () => window.removeEventListener("resize", onResize);
  }, []);

  // Dynamic HANA detection probe (T8): skip spurious 404 probes on live tenants whose
  // GET /tenants summary reports `has_hana_sandbox: false`, while keeping probes active
  // for HANA tenants (`true`) and mocked-live tests (`undefined`).
  const shouldProbeHana = liveAuthenticated && activeTenantObj?.has_hana_sandbox !== false;
  const hanaCoverageQuery = useQuery({
    queryKey: ["hana-coverage", activeTenant],
    queryFn: () => bomcadApi.getHanaCoverage(activeTenant),
    enabled: shouldProbeHana,
    retry: false,
  });

  useQueryErrorToast("what your SAP system holds", hanaCoverageQuery.error, shouldProbeHana, {
    ignoreStatuses: HANA_PROBE_IGNORE_STATUSES,
  });

  useEffect(() => {
    if (!liveAuthenticated) {
      setLiveHanaMetaForTenant(activeTenant, null);
      return;
    }
    if (hanaCoverageQuery.data) {
      const meta = buildHanaMetaFromCoverage(
        hanaCoverageQuery.data,
        activeTenant,
        activeTenantObj?.companies ?? [],
      );
      setLiveHanaMetaForTenant(activeTenant, meta.active ? meta : null);
    } else if (hanaCoverageQuery.isError) {
      setLiveHanaMetaForTenant(activeTenant, null);
    }
  }, [
    activeTenant,
    activeTenantObj,
    hanaCoverageQuery.data,
    hanaCoverageQuery.isError,
    liveAuthenticated,
    setLiveHanaMetaForTenant,
  ]);

  const offlineSync = useOfflineSync(activeTenant);
  const stream = useTenantEventStream(activeTenant, liveAuthenticated, {
    onEvent: ({ kind, payload }) => {
      if (kind.trim().toLowerCase() === "proposal.created") {
        const title =
          typeof payload?.title === "string" && payload.title.trim().length > 0
            ? payload.title.trim()
            : undefined;
        pushToast({
          tone: "info",
          title: "New request in Approvals",
          detail: title,
        });
      }
    },
  });

  useEffect(() => {
    let cancelled = false;
    const bootstrap = async () => {
      if (inBrowserSample) return;
      const local = await prepareLocalSession();
      if (cancelled) return;
      if (local.pendingDeepLink) {
        handleDeepLink(local.pendingDeepLink);
      }

      let serverLive = local.hasCredential;
      let serverNeedsSetup = false;
      try {
        const health = await bomcadApi.health();
        serverLive = true;
        serverNeedsSetup = health.hosted ? Boolean(invitation) : Boolean(health.needs_setup);
      } catch {
        // Offline or static Local Studio Preview without backend.
      }
      if (cancelled) return;
      setNeedsSetup(serverNeedsSetup);

      if (!serverLive) {
        setIsLiveServerConnected(false);
        return;
      }

      if (serverNeedsSetup && !local.hasCredential && !hadLoopbackSession()) {
        setTenants([]);
        setActiveTenant("");
        hydrateAuthSession(null);
        setIsLiveServerConnected(true);
        return;
      }

      try {
        const me = await bomcadApi.authMe();
        if (cancelled) return;
        let resolvedTenants: TenantSummary[] = [];
        try {
          const tenantList = await bomcadApi.listTenants();
          resolvedTenants = Array.isArray(tenantList.tenants) ? tenantList.tenants : [];
        } catch {
          resolvedTenants = [];
        }
        if (cancelled) return;

        if (resolvedTenants.length > 0) {
          setTenants(resolvedTenants);
          const matched = resolvedTenants.find((t) => t.slug === activeTenant);
          const target = matched ?? resolvedTenants[0];
          if (!matched) {
            setActiveTenant(target.slug);
          }
          if (!hasExplicitInitialRoute() && !local.pendingDeepLink) {
            navigate(returnPage(target, me));
          }
        } else {
          // CRITICAL: 0 tenants on live server -> clear DEMO_TENANTS and open onboarding.
          setTenants([]);
          setActiveTenant("");
        }

        hydrateAuthSession(me);
        setNeedsSetup(false);
        setIsLiveServerConnected(true);
      } catch {
        // Server is live, but user is not signed in yet -> clear DEMO_TENANTS and open clean auth gate.
        forgetLoopbackSession();
        if (cancelled) return;
        setTenants([]);
        setActiveTenant("");
        hydrateAuthSession(null);
        setIsLiveServerConnected(true);
      }
    };
    void bootstrap().finally(() => {
      if (openingWorkspace && !cancelled) setOpeningWorkspace(false);
    });
    return () => {
      cancelled = true;
    };
  }, []);

  const renderDestination = () => {
    switch (destination) {
      // Engineering
      case "eng.parts":
        return <PartsStageView />;
      case "eng.cnc":
        return <CncGcodeView />;
      case "eng.materials":
        return <MaterialsBomView />;
      case "eng.fit":
        return <FitChecksView />;
      case "eng.eco":
        return <ChangesEcoView />;
      // Operations
      case "ops.overview":
        return <OpsOverviewView />;
      case "ops.review":
        return <PendingReviewView />;
      case "ops.planning":
        return <PlanningApsView />;
      case "ops.inventory":
        return <InventoryRemnantsView key="stock" section="stock" />;
      case "ops.purchasing":
        return <InventoryRemnantsView key="purchasing" section="purchasing" />;
      case "ops.mes":
        return <ShopFloorMesView />;
      case "ops.quality":
        return <QualityCertsView />;
      case "ops.quotes":
        return <SalesCpqView workspace="quotes" />;
      case "ops.sales":
        return <SalesCpqView workspace="orders" />;
      case "ops.escalations":
        return <EscalationsView />;
      case "work.jobs":
        return <JobsView />;
      case "work.projects":
        return <ProjectsView />;
      case "work.issues":
        return <IssuesView />;
      case "ops.master":
        return <MasterDataView />;
      case "ops.integrations":
        return <IntegrationsImportView />;
      // Books
      case "books.overview":
        return <BooksOverviewView offlineQueuedCount={offlineSync.queued.length} />;
      case "books.money-in":
        return <MoneyInView offlineSync={offlineSync} />;
      case "books.money-out":
        return <MoneyOutView />;
      case "books.banking":
        return <BankingReconView />;
      case "books.reports":
        return <ReportsCpaView />;
      case "books.assets-tax":
        return <AssetsLoansTaxView />;
    }
  };

  const showAuthGate = isLiveServerConnected && !authUser;
  const showOnboardingGate = isLiveServerConnected && Boolean(authUser) && tenants.length === 0;
  const isColdStartGate = openingWorkspace || showAuthGate || showOnboardingGate;

  const isMobileOverlayActive = !isColdStartGate && viewportWidth <= 780 && sidebarOpen;
  const isInspectorOverlayActive = !isColdStartGate && inspectorOpen;
  const showDrawerScrim = isMobileOverlayActive || isInspectorOverlayActive;
  const isFullBleedStudio = !isColdStartGate && destination === "eng.parts";

  const shellClass = [
    "app-shell",
    "app-frame",
    isColdStartGate || !sidebarOpen ? "sidebar-closed" : "",
    isColdStartGate || !inspectorOpen ? "inspector-closed" : "",
    isFullBleedStudio ? "is-studio-view" : "",
  ]
    .filter(Boolean)
    .join(" ");

  return (
    <div className={shellClass}>
      <div className={`app-body${isColdStartGate || !sidebarOpen ? " sidebar-collapsed" : ""}`}>
        {!isColdStartGate && sidebarOpen && (
          <Sidebar />
        )}
        <div className="main-col">
          <Topbar
            offlineSync={offlineSync}
            streamStatus={stream.status}
            isColdStartGate={isColdStartGate}
            onOpenBackupRestore={() => setBackupRestoreOpen(true)}
          />
          <main key={activeTenant} className={`main-pane${isFullBleedStudio ? " main-pane--studio" : ""}`} tabIndex={-1}>
            {openingWorkspace ? (
              <div className="card-body cell-muted" role="status">Opening workspace…</div>
            ) : showAuthGate ? (
              <WelcomeSetupView mode="auth" />
            ) : showOnboardingGate ? (
              <WelcomeSetupView mode="onboarding" />
            ) : (
              <Suspense fallback={<div className="card-body cell-muted" role="status">Opening page…</div>}>
                {renderDestination()}
              </Suspense>
            )}
          </main>
        </div>
      </div>
      {!isColdStartGate && !inBrowserSample && (
        <BottomDock offlineSync={offlineSync} onOpenBackupRestore={() => setBackupRestoreOpen(true)} />
      )}
      {showDrawerScrim && (
        <div
          className="drawer-scrim open"
          aria-hidden="true"
          data-testid="drawer-scrim"
          onClick={() => {
            if (isMobileOverlayActive) setSidebarOpen(false);
            if (isInspectorOverlayActive) setInspectorOpen(false);
          }}
        />
      )}
      {!isColdStartGate && <PropertiesInspector />}
      {!isColdStartGate && (
        <BackupRestoreModal
          open={backupRestoreOpen}
          onClose={() => setBackupRestoreOpen(false)}
        />
      )}
      {!openingWorkspace && !inBrowserSample && <CommandPalette onOpenBackupRestore={() => setBackupRestoreOpen(true)} />}
      {!isColdStartGate && liveAuthenticated && !inBrowserSample && activeTenant && <Suspense fallback={null}>
        <ReceiveWork key={activeTenant} />
      </Suspense>}
      <CreateTenantModal />
      <AuthModal />
      <AgentConnectModal />
      <ToastStack />
    </div>
  );
}

export function App() {
  return (
    <AppStateProvider>
      <WorkspaceShell />
    </AppStateProvider>
  );
}
