import { useEffect, useState } from "react";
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
    backendLive,
    setBackendLive,
    setAuthUser,
  } = useAppState();

  const [pendingReviewCount, setPendingReviewCount] = useState(
    () => DEMO_PROPOSALS.filter((p) => p.status === "verified").length,
  );
  const cocBlockedCount = DEMO_QUALITY_CERTS.filter(
    (c) => c.cocStatus === "COC_EVIDENCE_MISSING",
  ).length;

  const offlineSync = useOfflineSync(activeTenant);
  const stream = useTenantEventStream(activeTenant, backendLive);

  // One-shot startup bootstrap: attempt desktop loopback exchange, then hydrate auth/tenants if live.
  useEffect(() => {
    let cancelled = false;
    const bootstrap = async () => {
      await attemptLoopbackExchange();
      try {
        const me = await bomcadApi.authMe();
        if (cancelled) return;
        setAuthUser({ email: me.email, display_name: me.display_name });
        setBackendLive(true);
        const tenantList = await bomcadApi.listTenants();
        if (!cancelled && tenantList.tenants.length > 0) {
          setTenants(tenantList.tenants);
          if (!tenantList.tenants.some((t) => t.slug === activeTenant)) {
            setActiveTenant(tenantList.tenants[0].slug);
          }
        }
      } catch {
        // Offline or unauthenticated local studio preview — stays crisp and interactive.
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
