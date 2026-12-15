import React, { useEffect, useState } from "react";
import { render } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { ToastStack } from "../components/ToastStack";
import { AppStateProvider, buildHanaMetaFromCoverage, useAppState } from "../state/AppStateContext";
import type { BusinessProfile, CapabilityMap, TenantSummary } from "../types/domain";

/**
 * Renders a view signed in to a live server: one company of the given kind, optional
 * capabilities for the member, and the toast stack. Tests answer the API through `fetch` mocks.
 */
export interface CapturedRequest {
  method: string;
  path: string;
  search: string;
  body: unknown;
}

export function jsonResp(data: unknown, status = 200) {
  return new Response(JSON.stringify(data), {
    status,
    headers: { "Content-Type": "application/json" },
  });
}

export function makeTenant(slug: string, profile: BusinessProfile, companies = ["US01"]): TenantSummary {
  return {
    slug,
    legal_name: `${slug} Industrial`,
    business_profile: profile,
    schema_version: 2,
    last_seq: 42,
    event_count: 42,
    companies,
    wal_mode: true,
    reader_pool_size: 4,
  };
}

function LiveBoot({
  tenant,
  tenants,
  hanaCoverage,
  capabilities,
  children,
}: {
  tenant: string;
  tenants: TenantSummary[];
  hanaCoverage?: Record<string, unknown>;
  capabilities?: Partial<CapabilityMap>;
  children: React.ReactNode;
}) {
  const {
    setTenants,
    setActiveTenant,
    setIsLiveServerConnected,
    setAuthUser,
    hydrateAuthSession,
    setLiveHanaMetaForTenant,
  } = useAppState();
  const [ready, setReady] = useState(false);

  useEffect(() => {
    setTenants(tenants);
    setActiveTenant(tenant);
    setIsLiveServerConnected(true);
    if (capabilities) {
      const resolvedCaps: Partial<CapabilityMap> = {
        is_admin: false,
        is_agent: false,
        can_read_all: true,
        can_write_draft: true,
        ...capabilities,
      };
      hydrateAuthSession({
        email: "ops@bomcad.test",
        display_name: "Ops Manager",
        default_capabilities: resolvedCaps,
        memberships: [
          {
            tenant_slug: tenant,
            roles: [],
            capabilities: resolvedCaps,
          },
        ],
      });
    } else {
      setAuthUser({ email: "ops@bomcad.test", display_name: "Ops Manager" });
    }
    if (hanaCoverage) {
      setLiveHanaMetaForTenant(
        tenant,
        buildHanaMetaFromCoverage(hanaCoverage, tenant, tenants[0]?.companies ?? []),
      );
    } else {
      setLiveHanaMetaForTenant(tenant, null);
    }
    setReady(true);
  }, [
    tenant,
    tenants,
    hanaCoverage,
    capabilities,
    setTenants,
    setActiveTenant,
    setIsLiveServerConnected,
    setAuthUser,
    hydrateAuthSession,
    setLiveHanaMetaForTenant,
  ]);

  if (!ready) return null;
  return (
    <>
      {children}
      <ToastStack />
    </>
  );
}

export function renderLive(
  tenant: string,
  profile: BusinessProfile,
  node: React.ReactNode,
  opts?: {
    companies?: string[];
    hanaCoverage?: Record<string, unknown>;
    capabilities?: Partial<CapabilityMap>;
  },
) {
  const qc = new QueryClient({
    defaultOptions: { queries: { retry: false } },
  });
  const tenants = [makeTenant(tenant, profile, opts?.companies ?? ["US01"])];
  return render(
    <QueryClientProvider client={qc}>
      <AppStateProvider>
        <LiveBoot
          tenant={tenant}
          tenants={tenants}
          hanaCoverage={opts?.hanaCoverage}
          capabilities={opts?.capabilities}
        >
          {node}
        </LiveBoot>
      </AppStateProvider>
    </QueryClientProvider>,
  );
}
