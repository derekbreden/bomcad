import { useEffect, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { attemptLoopbackExchange, bomcadApi } from "./api/client";
import { useTenantEventStream } from "./api/sse";
import { useQueryErrorToast } from "./api/useQueryErrorToast";
import { AuthModal } from "./components/AuthModal";
import { CommandPalette } from "./components/CommandPalette";
import { CreateTenantModal } from "./components/CreateTenantModal";
import { PropertiesInspector } from "./components/PropertiesInspector";
import { Sidebar } from "./components/Sidebar";
import { ToastStack } from "./components/ToastStack";
import { Topbar } from "./components/Topbar";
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
import { MasterDataView } from "./areas/operations/MasterDataView";
import { IntegrationsImportView } from "./areas/operations/IntegrationsImportView";
import { BooksOverviewView } from "./areas/books/BooksOverviewView";
import { MoneyInView } from "./areas/books/MoneyInView";
import { MoneyOutView } from "./areas/books/MoneyOutView";
import { BankingReconView } from "./areas/books/BankingReconView";
import { ReportsCpaView } from "./areas/books/ReportsCpaView";
import { AssetsLoansTaxView } from "./areas/books/AssetsLoansTaxView";
import { DEMO_PROPOSALS, DEMO_QUALITY_CERTS } from "./data/demoWorkspace";
import { useOfflineSync } from "./offline/useOfflineSync";
import {
  AppStateProvider,
  buildHanaMetaFromCoverage,
  useAppState,
} from "./state/AppStateContext";
import type { TenantSummary } from "./types/domain";

const HANA_PROBE_IGNORE_STATUSES = [404, 401];

function WorkspaceShell() {
  const {
    destination,
    sidebarOpen,
    inspectorOpen,
    activeTenant,
    activeTenantObj,
    setTenants,
    setActiveTenant,
    setLiveHanaMetaForTenant,
    isLiveServerConnected,
    setIsLiveServerConnected,
    authUser,
    setAuthUser,
    handleDeepLink,
  } = useAppState();

  const [pendingReviewCount, setPendingReviewCount] = useState(
    () => DEMO_PROPOSALS.filter((p) => p.status === "verified").length,
  );

  const liveAuthenticated = isLiveServerConnected && Boolean(authUser) && Boolean(activeTenant);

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
  const stream = useTenantEventStream(activeTenant, liveAuthenticated);

  // One-shot startup bootstrap:
  // 1. Discover Tauri v2 local server info / loopback token & pending deep link.
  // 2. Probe `/api/v2/health` to set authoritative `isLiveServerConnected`.
  // 3. Hydrate `/api/v2/auth/me` and `/api/v2/tenants` when live & authenticated.
  useEffect(() => {
    let cancelled = false;
    const bootstrap = async () => {
      const exchange = await attemptLoopbackExchange();
      if (cancelled) return;
      if (exchange.pendingDeepLink) {
        handleDeepLink(exchange.pendingDeepLink);
      }

      let serverLive = exchange.exchanged;
      try {
        await bomcadApi.health();
        serverLive = true;
      } catch {
        // Offline or static Local Studio Preview without backend.
      }
      if (cancelled) return;
      setIsLiveServerConnected(serverLive);

      if (exchange.user) {
        setAuthUser({
          email: exchange.user.email,
          display_name: exchange.user.display_name,
        });
      }

      if (!serverLive) return;

      try {
        const me = await bomcadApi.authMe();
        if (cancelled) return;
        const email = me.email || me.user?.email || "";
        const displayName = me.display_name || me.user?.display_name || email || "Owner";
        let resolvedTenants: TenantSummary[] = [];
        try {
          const tenantList = await bomcadApi.listTenants();
          resolvedTenants = tenantList.tenants ?? [];
        } catch {
          // Keep current tenant list if `/tenants` fails transiently.
        }
        if (cancelled) return;
        if (resolvedTenants.length > 0) {
          setTenants(resolvedTenants);
          if (!resolvedTenants.some((t) => t.slug === activeTenant)) {
            setActiveTenant(resolvedTenants[0].slug);
          }
        }
        setAuthUser({ email, display_name: displayName });
        setIsLiveServerConnected(true);
      } catch {
        // Server is live (`isLiveServerConnected = true`), but user is not signed in yet.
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

  const shellClass = [
    "app-shell",
    !sidebarOpen ? "sidebar-closed" : "",
    !inspectorOpen ? "inspector-closed" : "",
  ]
    .filter(Boolean)
    .join(" ");

  return (
    <div className={shellClass}>
      <Topbar offlineSync={offlineSync} streamStatus={stream.status} />
      {sidebarOpen && (
        <Sidebar
          pendingReviewCount={effectivePendingReviewCount}
          cocBlockedCount={cocBlockedCount}
          offlineQueuedCount={offlineSync.queued.length}
        />
      )}
      <main className="main-pane" tabIndex={-1}>
        {renderDestination()}
      </main>
      <PropertiesInspector />
      <CommandPalette />
      <CreateTenantModal />
      <AuthModal />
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
