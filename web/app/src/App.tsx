import { useEffect, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { attemptLoopbackExchange, bomcadApi } from "./api/client";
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
import { PartsStageView } from "./areas/engineering/PartsStageView";
import { CncGcodeView } from "./areas/engineering/CncGcodeView";
import { MaterialsBomView } from "./areas/engineering/MaterialsBomView";
import { FitChecksView } from "./areas/engineering/FitChecksView";
import { ChangesEcoView } from "./areas/engineering/ChangesEcoView";
import { OpsOverviewView } from "./areas/operations/OpsOverviewView";
import { PendingReviewView } from "./areas/operations/PendingReviewView";
import { PlanningApsView } from "./areas/operations/PlanningApsView";
import { InventoryRemnantsView } from "./areas/operations/InventoryRemnantsView";
import { ShopFloorMesView } from "./areas/operations/ShopFloorMesView";
import { QualityCertsView } from "./areas/operations/QualityCertsView";
import { SalesCpqView } from "./areas/operations/SalesCpqView";
import { IssuesView } from "./areas/issues/IssuesView";
import { MasterDataView } from "./areas/operations/MasterDataView";
import { IntegrationsImportView } from "./areas/operations/IntegrationsImportView";
import { BooksOverviewView } from "./areas/books/BooksOverviewView";
import { MoneyInView } from "./areas/books/MoneyInView";
import { MoneyOutView } from "./areas/books/MoneyOutView";
import { BankingReconView } from "./areas/books/BankingReconView";
import { ReportsCpaView } from "./areas/books/ReportsCpaView";
import { AssetsLoansTaxView } from "./areas/books/AssetsLoansTaxView";
import { DEMO_PROPOSALS, DEMO_QUALITY_CERTS } from "./data/demoWorkspace";
import { getProfileConfig } from "./lib/profiles";
import { useOfflineSync } from "./offline/useOfflineSync";
import {
  AppStateProvider,
  buildHanaMetaFromCoverage,
  hasExplicitInitialRoute,
  useAppState,
} from "./state/AppStateContext";
import type { TenantSummary } from "./types/domain";

const HANA_PROBE_IGNORE_STATUSES = [404, 401];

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

  const [pendingReviewCount, setPendingReviewCount] = useState(
    () => DEMO_PROPOSALS.filter((p) => p.status === "verified").length,
  );
  const [backupRestoreOpen, setBackupRestoreOpen] = useState(false);
  const [viewportWidth, setViewportWidth] = useState<number>(() =>
    typeof window === "undefined" ? 1280 : window.innerWidth,
  );

  useEffect(() => {
    if (typeof window === "undefined") return;
    const onResize = () => setViewportWidth(window.innerWidth);
    window.addEventListener("resize", onResize);
    return () => window.removeEventListener("resize", onResize);
  }, []);

  const liveOverviewQuery = useQuery({
    queryKey: ["shell-overview", activeTenant],
    queryFn: () => bomcadApi.getOverview(activeTenant),
    enabled: liveAuthenticated,
    retry: false,
  });

  const liveProposalsCountQuery = useQuery({
    queryKey: ["proposals-badge", activeTenant],
    queryFn: () => bomcadApi.listProposals(activeTenant),
    enabled: liveAuthenticated,
    retry: false,
  });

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

  useQueryErrorToast("SAP HANA coverage probe", hanaCoverageQuery.error, shouldProbeHana, {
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

  useEffect(() => {
    if (!isLiveServerConnected) return;
    if (Array.isArray(liveProposalsCountQuery.data?.proposals)) {
      const count = liveProposalsCountQuery.data.proposals.filter((p) => {
        const st = String(p.status ?? "").toLowerCase();
        return st === "verified" || st === "pending_approval";
      }).length;
      setPendingReviewCount(count);
    } else if (liveOverviewQuery.data) {
      const count = Number(
        liveOverviewQuery.data.proposals?.pending_count ??
          liveOverviewQuery.data.verified_proposals ??
          liveOverviewQuery.data.pending_proposals ??
          0,
      );
      setPendingReviewCount(Number.isFinite(count) ? count : 0);
    }
  }, [isLiveServerConnected, liveProposalsCountQuery.data, liveOverviewQuery.data]);

  const effectivePendingReviewCount = isLiveServerConnected
    ? Array.isArray(liveProposalsCountQuery.data?.proposals)
      ? pendingReviewCount
      : Number(
          liveOverviewQuery.data?.proposals?.pending_count ??
            liveOverviewQuery.data?.verified_proposals ??
            liveOverviewQuery.data?.pending_proposals ??
            0,
        )
    : pendingReviewCount;

  const cocBlockedCount = isLiveServerConnected
    ? Number(
        liveOverviewQuery.data?.quality?.coc_blocked_count ??
          liveOverviewQuery.data?.coc_blocked_count ??
          0,
      )
    : DEMO_QUALITY_CERTS.filter((c) => c.cocStatus === "COC_EVIDENCE_MISSING").length;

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
          title: "New draft ready for review",
          detail: title ?? "Open Pending Review to inspect and approve.",
        });
      }
    },
  });

  // One-shot startup bootstrap:
  // 1. Discover Tauri v2 local server info / loopback token & pending deep link.
  // 2. Probe `/api/status` to set authoritative `isLiveServerConnected` and `needsSetup`.
  // 3. Hydrate `/api/auth/me` and `/api/tenants` when live; NEVER leave DEMO_TENANTS active on a live server.
  useEffect(() => {
    let cancelled = false;
    const bootstrap = async () => {
      const exchange = await attemptLoopbackExchange();
      if (cancelled) return;
      if (exchange.pendingDeepLink) {
        handleDeepLink(exchange.pendingDeepLink);
      }

      let serverLive = exchange.exchanged;
      let serverNeedsSetup = false;
      try {
        const health = await bomcadApi.health();
        serverLive = true;
        serverNeedsSetup = Boolean(health.needs_setup);
      } catch {
        // Offline or static Local Studio Preview without backend.
      }
      if (cancelled) return;
      setNeedsSetup(serverNeedsSetup);

      if (!serverLive) {
        setIsLiveServerConnected(false);
        return;
      }

      // Skip unauthenticated /auth/me probe on brand-new 0-user servers when loopback didn't sign in,
      // avoiding a spurious 401 console error during Minute-0 cold start.
      if (serverNeedsSetup && !exchange.exchanged) {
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
          if (!hasExplicitInitialRoute() && !exchange.pendingDeepLink) {
            const cfg = getProfileConfig(target.business_profile, {
              isLive: true,
              hasHanaSandbox: Boolean(target.has_hana_sandbox),
            });
            navigate(cfg.defaultRoute);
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
        if (cancelled) return;
        setTenants([]);
        setActiveTenant("");
        hydrateAuthSession(null);
        setIsLiveServerConnected(true);
      }
    };
    void bootstrap();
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
        return <PendingReviewView onPendingCountChange={setPendingReviewCount} />;
      case "ops.planning":
        return <PlanningApsView />;
      case "ops.inventory":
        return <InventoryRemnantsView />;
      case "ops.mes":
        return <ShopFloorMesView />;
      case "ops.quality":
        return <QualityCertsView />;
      case "ops.sales":
        return <SalesCpqView />;
      case "ops.issues":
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
  const isColdStartGate = showAuthGate || showOnboardingGate;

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
          <Sidebar
            pendingReviewCount={effectivePendingReviewCount}
            cocBlockedCount={cocBlockedCount}
            offlineQueuedCount={offlineSync.queued.length}
          />
        )}
        <div className="main-col">
          <Topbar
            offlineSync={offlineSync}
            streamStatus={stream.status}
            isColdStartGate={isColdStartGate}
            onOpenBackupRestore={() => setBackupRestoreOpen(true)}
          />
          <main className={`main-pane${isFullBleedStudio ? " main-pane--studio" : ""}`} tabIndex={-1}>
            {showAuthGate ? (
              <WelcomeSetupView mode="auth" />
            ) : showOnboardingGate ? (
              <WelcomeSetupView mode="onboarding" />
            ) : (
              renderDestination()
            )}
          </main>
        </div>
      </div>
      {!isColdStartGate && (
        <BottomDock
          offlineSync={offlineSync}
          streamStatus={stream.status}
          isColdStartGate={isColdStartGate}
          onOpenBackupRestore={() => setBackupRestoreOpen(true)}
        />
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
      <CommandPalette onOpenBackupRestore={() => setBackupRestoreOpen(true)} />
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
