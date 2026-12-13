import { useEffect, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { attemptLoopbackExchange, bomcadApi } from "./api/client";
import { useTenantEventStream } from "./api/sse";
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
import { AppStateProvider, useAppState } from "./state/AppStateContext";

function WorkspaceShell() {
  const {
    destination,
    sidebarOpen,
    inspectorOpen,
    activeTenant,
    setTenants,
    setActiveTenant,
    isLiveServerConnected,
    setIsLiveServerConnected,
    setAuthUser,
    handleDeepLink,
  } = useAppState();

  const [pendingReviewCount, setPendingReviewCount] = useState(
    () => DEMO_PROPOSALS.filter((p) => p.status === "verified").length,
  );

  const liveOverviewQuery = useQuery({
    queryKey: ["shell-overview", activeTenant],
    queryFn: () => bomcadApi.getOverview(activeTenant),
    enabled: isLiveServerConnected,
    retry: false,
  });

  const liveProposalsCountQuery = useQuery({
    queryKey: ["proposals-badge", activeTenant],
    queryFn: () => bomcadApi.listProposals(activeTenant),
    enabled: isLiveServerConnected,
    retry: false,
  });

  useEffect(() => {
    if (!isLiveServerConnected) return;
    if (liveProposalsCountQuery.data?.proposals) {
      const count = liveProposalsCountQuery.data.proposals.filter((p) => {
        const st = String(p.status ?? "").toLowerCase();
        return st === "verified" || st === "pending_approval";
      }).length;
      setPendingReviewCount(count);
    }
  }, [isLiveServerConnected, liveProposalsCountQuery.data]);

  const cocBlockedCount = isLiveServerConnected
    ? Number(liveOverviewQuery.data?.coc_blocked_count ?? 0)
    : DEMO_QUALITY_CERTS.filter((c) => c.cocStatus === "COC_EVIDENCE_MISSING").length;

  const offlineSync = useOfflineSync(activeTenant);
  const stream = useTenantEventStream(activeTenant, isLiveServerConnected);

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
        setAuthUser({ email, display_name: displayName });
        setIsLiveServerConnected(true);
        const tenantList = await bomcadApi.listTenants();
        if (!cancelled && tenantList.tenants.length > 0) {
          setTenants(tenantList.tenants);
          if (!tenantList.tenants.some((t) => t.slug === activeTenant)) {
            setActiveTenant(tenantList.tenants[0].slug);
          }
        }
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
          pendingReviewCount={pendingReviewCount}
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
