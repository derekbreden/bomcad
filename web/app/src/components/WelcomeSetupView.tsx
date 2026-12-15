import React, { useEffect, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  ArrowRight,
  Box,
  Building2,
  Check,
  Cpu,
  Factory,
  FileSpreadsheet,
  KeyRound,
  Lock,
  Sparkles,
  Sprout,
  Truck,
} from "lucide-react";
import {
  bomcadApi,
  formatApiError,
  getStoredBearerToken,
  setStoredBearerToken,
} from "../api/client";
import { slugifyTenant } from "../lib/format";
import { emitNavHints } from "../lib/navHints";
import { getProfileConfig } from "../lib/profiles";
import { hasExplicitInitialRoute, useAppState } from "../state/AppStateContext";
import {
  BUSINESS_PROFILE_META,
  type BusinessProfile,
  type DestinationId,
  type TenantSummary,
} from "../types/domain";

export interface WelcomeSetupViewProps {
  mode: "auth" | "onboarding";
}

type AuthTab = "register" | "login";
type QuickJumpTarget = "default" | "import_books" | "import_mfg_csv" | "upload_cad";

const MANUFACTURING_PROFILES = new Set<BusinessProfile>([
  "hardware_d2c",
  "cnc_job_shop",
  "enterprise_mfg",
]);

function isQuickJumpAllowedForProfile(
  target: QuickJumpTarget,
  profile: BusinessProfile,
): boolean {
  if (target === "default" || target === "import_books") return true;
  return MANUFACTURING_PROFILES.has(profile);
}

const PROFILE_CHOICES: Array<{
  id: BusinessProfile;
  title: string;
  summary: string;
}> = [
  {
    id: "hardware_d2c",
    title: "Hardware / D2C Maker",
    summary: "3D parts, bills of materials, assembly builds, and landed-cost accounting.",
  },
  {
    id: "ag_farm",
    title: "Farm / Agriculture",
    summary: "Schedule F accounts, crop and livestock tracking, equipment, and fuel tax credits.",
  },
  {
    id: "cnc_job_shop",
    title: "CNC Job Shop",
    summary: "Toolpath analysis, bar-stock remnants, shop-floor time tracking, and quality certificates.",
  },
  {
    id: "local_service",
    title: "Local Field Service",
    summary: "Recurring service routes, batch Friday billing, and offline visit logs.",
  },
  {
    id: "smb_general",
    title: "General Small Business",
    summary: "Double-entry accounting, invoices, bills, bank reconciliation, and CPA exports.",
  },
  {
    id: "enterprise_mfg",
    title: "Multi-Plant Manufacturing",
    summary: "Multi-plant material planning, work-center scheduling, and consolidated books.",
  },
];

const SAMPLE_WORKSPACES: Array<{
  profile: BusinessProfile;
  category: string;
  companyName: string;
  cardTitle?: string;
  highlights: string;
  detail: string;
  icon: React.ReactNode;
}> = [
  {
    profile: "hardware_d2c",
    category: "Hardware Product",
    companyName: "Sunpulse Telemetry",
    highlights: "3D, BOM & Books",
    detail: "Interactive 3D enclosure, multi-level bill of materials, build orders, and product costs.",
    icon: <Box size={16} style={{ color: "var(--accent)", flexShrink: 0 }} />,
  },
  {
    profile: "ag_farm",
    category: "Orchard & Farm",
    companyName: "Cedar Ridge Orchard",
    highlights: "Schedule F Books",
    detail: "Crop tracking, equipment and loans, Form 4136 fuel credits, and year-end CPA export.",
    icon: <Sprout size={16} style={{ color: "var(--status-green)", flexShrink: 0 }} />,
  },
  {
    profile: "cnc_job_shop",
    category: "CNC Job Shop",
    companyName: "Redstone Precision",
    highlights: "3D, Machining & Quality",
    detail: "Stock sizing, Haas and Fanuc toolpaths, bar remnants, and AS9102 inspection certificates.",
    icon: <Cpu size={16} style={{ color: "var(--accent)", flexShrink: 0 }} />,
  },
  {
    profile: "local_service",
    category: "Field Service",
    companyName: "Sparkline Exterior",
    highlights: "Routes & Batch Billing",
    detail: "Recurring customer routes, batch Friday invoicing, and mobile visit capture.",
    icon: <Truck size={16} style={{ color: "var(--status-orange)", flexShrink: 0 }} />,
  },
  {
    profile: "enterprise_mfg",
    category: "Manufacturing",
    companyName: "Midwest Hydraulic Controls",
    cardTitle: "Midwest Hydraulic Controls",
    highlights: "Multi-Plant MRP",
    detail:
      "Sales Orders, CRM & 3D Configurator, multi-plant MRP/purchasing, scheduling, and consolidated books.",
    icon: <Factory size={16} style={{ color: "var(--status-blue-ink)", flexShrink: 0 }} />,
  },
];

function BrandCubeMark() {
  return (
    <span
      className="brand-dot"
      aria-hidden="true"
      style={{ width: 32, height: 32, borderRadius: 8 }}
    >
      <svg width="18" height="18" viewBox="0 0 24 24" fill="none">
        <path
          d="M12 2.5L21 7.75V18.25L12 23.5L3 18.25V7.75L12 2.5Z"
          stroke="#FCFDFD"
          strokeWidth="2.2"
          strokeLinejoin="round"
        />
        <path d="M12 2.5V13M12 13L21 7.75M12 13L3 7.75" stroke="#FFB224" strokeWidth="2" />
      </svg>
    </span>
  );
}

export function WelcomeSetupView({ mode }: WelcomeSetupViewProps) {
  const queryClient = useQueryClient();
  const {
    needsSetup,
    setNeedsSetup,
    authUser,
    hydrateAuthSession,
    setIsLiveServerConnected,
    setTenants,
    activeTenant,
    setActiveTenant,
    navigate,
    pushToast,
  } = useAppState();

  // Auth mode state
  const [authTab, setAuthTab] = useState<AuthTab>(needsSetup ? "register" : "login");
  const [displayName, setDisplayName] = useState("");
  const [email, setEmail] = useState("");
  const [password, setPassword] = useState("");
  const [bearerToken, setBearerToken] = useState(() => getStoredBearerToken() ?? "");
  const [authBusy, setAuthBusy] = useState(false);
  const [authError, setAuthError] = useState<string | null>(null);

  // Onboarding mode state
  const [companyName, setCompanyName] = useState("");
  const [customSlug, setCustomSlug] = useState("");
  const [slugEdited, setSlugEdited] = useState(false);
  const [showSlugField, setShowSlugField] = useState(false);
  const [profile, setProfile] = useState<BusinessProfile>("hardware_d2c");
  const [quickJump, setQuickJump] = useState<QuickJumpTarget>("default");
  const [creatingBusiness, setCreatingBusiness] = useState(false);
  const [seedingSample, setSeedingSample] = useState<BusinessProfile | null>(null);
  const [onboardingError, setOnboardingError] = useState<string | null>(null);

  const serverStatusQuery = useQuery({
    queryKey: ["server-status"],
    queryFn: () => bomcadApi.health(),
    retry: false,
    staleTime: 60_000,
  });
  const serverAuthMode =
    typeof serverStatusQuery.data?.auth_mode === "string"
      ? serverStatusQuery.data.auth_mode.trim().toLowerCase()
      : "";
  const serverLoopbackEnabled =
    typeof serverStatusQuery.data?.loopback_enabled === "boolean"
      ? serverStatusQuery.data.loopback_enabled
      : undefined;
  const isMultiUserServer =
    serverAuthMode === "multi_user" ||
    (serverAuthMode !== "" && serverAuthMode !== "local_single_owner") ||
    serverLoopbackEnabled === false;
  const createAccountLabel = isMultiUserServer
    ? "Create Administrator Account"
    : "Create Local Owner Account";

  useEffect(() => {
    setAuthTab(needsSetup ? "register" : "login");
  }, [needsSetup]);

  const hydrateAfterAuth = async () => {
    const me = await bomcadApi.authMe();

    let resolvedTenants: TenantSummary[] = [];
    try {
      const tenantRes = await bomcadApi.listTenants();
      resolvedTenants = Array.isArray(tenantRes.tenants) ? tenantRes.tenants : [];
    } catch {
      resolvedTenants = [];
    }

    setNeedsSetup(false);
    setIsLiveServerConnected(true);
    hydrateAuthSession(me);

    if (resolvedTenants.length > 0) {
      setTenants(resolvedTenants);
      const chosen =
        resolvedTenants.find((t) => t.slug === activeTenant) ?? resolvedTenants[0];
      setActiveTenant(chosen.slug);
      if (!hasExplicitInitialRoute()) {
        const cfg = getProfileConfig(chosen.business_profile, {
          isLive: true,
          hasHanaSandbox: Boolean(chosen.has_hana_sandbox),
        });
        navigate(cfg.defaultRoute);
      }
    } else {
      setTenants([]);
      setActiveTenant("");
    }

    void queryClient.invalidateQueries();
  };

  const handleAuthSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    setAuthBusy(true);
    setAuthError(null);
    try {
      const cleanEmail = email.trim();
      if (!cleanEmail || !password) {
        setAuthError("Enter your email address and password.");
        return;
      }

      if (authTab === "register") {
        const cleanName = displayName.trim() || cleanEmail.split("@")[0] || "Owner";
        await bomcadApi.register(cleanEmail, cleanName, password);
      }
      await bomcadApi.login(cleanEmail, password);
      await hydrateAfterAuth();
      pushToast({
        tone: "ok",
        title:
          authTab === "register"
            ? isMultiUserServer
              ? "Administrator account created"
              : "Local owner account created"
            : "Signed in",
      });
    } catch (err) {
      const formatted = formatApiError(err);
      setAuthError(formatted.message || "Could not sign in. Please check your details and try again.");
    } finally {
      setAuthBusy(false);
    }
  };

  const handleTokenSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    setAuthBusy(true);
    setAuthError(null);
    try {
      const cleanToken = bearerToken.trim();
      if (!cleanToken) {
        setAuthError("Paste a personal or agent access token to continue.");
        return;
      }
      setStoredBearerToken(cleanToken);
      await hydrateAfterAuth();
      pushToast({ tone: "ok", title: "Signed in with access token" });
    } catch (err) {
      const formatted = formatApiError(err);
      setAuthError(formatted.message || "Could not sign in with that access token.");
    } finally {
      setAuthBusy(false);
    }
  };

  const handleCreateBusiness = async (e: React.FormEvent) => {
    e.preventDefault();
    const cleanName = companyName.trim();
    const cleanSlug = (customSlug || slugifyTenant(cleanName)).trim();
    if (!cleanName || !cleanSlug) {
      setOnboardingError("Enter your company name to create a workspace.");
      return;
    }

    setCreatingBusiness(true);
    setOnboardingError(null);
    try {
      const created = await bomcadApi.createTenant({
        slug: cleanSlug,
        legal_name: cleanName,
        company_code: "US01",
        business_profile: profile,
        currency: "USD",
        fiscal_year_start_month: 1,
        country_iso2: "US",
      });

      const fallbackEntry: TenantSummary = {
        ...(created.health ?? {
          schema_version: 2,
          last_seq: 1,
          event_count: 1,
          companies: ["US01"],
          wal_mode: true,
          reader_pool_size: 4,
        }),
        slug: created.slug,
        legal_name: cleanName,
        business_profile: created.health?.business_profile ?? profile,
      };

      try {
        const refreshed = await bomcadApi.listTenants();
        const list = Array.isArray(refreshed.tenants) ? refreshed.tenants : [];
        if (list.length > 0) {
          setTenants(
            list.some((t) => t.slug === created.slug) ? list : [...list, fallbackEntry],
          );
        } else {
          setTenants([fallbackEntry]);
        }
      } catch {
        setTenants([fallbackEntry]);
      }

      const cfg = getProfileConfig(profile, { isLive: true, hasHanaSandbox: false });
      const activeQuickJump = isQuickJumpAllowedForProfile(quickJump, profile)
        ? quickJump
        : "default";
      let targetDest: DestinationId = cfg.defaultRoute;
      if (activeQuickJump === "import_books") {
        emitNavHints({ "bomcad.books.openQuickBooksImport": "1" });
        targetDest = "books.overview";
      } else if (activeQuickJump === "import_mfg_csv") {
        targetDest = "ops.integrations";
      } else if (activeQuickJump === "upload_cad") {
        targetDest = "eng.parts";
      }

      setActiveTenant(created.slug);
      navigate(targetDest);
      void queryClient.invalidateQueries();
      pushToast({
        tone: "ok",
        title: `Workspace ready for ${cleanName}`,
        detail: `${created.coa_accounts_seeded} starter accounts configured for ${BUSINESS_PROFILE_META[profile].label}.`,
      });
    } catch (err) {
      const formatted = formatApiError(err);
      setOnboardingError(formatted.message || "Could not create your company workspace.");
    } finally {
      setCreatingBusiness(false);
    }
  };

  const handleSeedSample = async (sample: (typeof SAMPLE_WORKSPACES)[number]) => {
    setSeedingSample(sample.profile);
    setOnboardingError(null);
    try {
      const res = await bomcadApi.seedSampleTenant({
        sample: sample.profile,
        reuse_existing: true,
      });

      const fallbackEntry: TenantSummary = {
        ...(res.health ?? {
          schema_version: 2,
          last_seq: 1,
          event_count: 1,
          companies: ["US01"],
          wal_mode: true,
          reader_pool_size: 4,
        }),
        slug: res.slug,
        legal_name: res.legal_name ?? res.health?.legal_name ?? sample.companyName,
        business_profile: res.business_profile ?? res.health?.business_profile ?? sample.profile,
      };

      let resolvedList: TenantSummary[] = [fallbackEntry];
      try {
        const refreshed = await bomcadApi.listTenants();
        if (Array.isArray(refreshed.tenants) && refreshed.tenants.length > 0) {
          resolvedList = refreshed.tenants.some((t) => t.slug === res.slug)
            ? refreshed.tenants
            : [...refreshed.tenants, fallbackEntry];
        }
      } catch {
        // Use fallbackEntry from seed response.
      }

      const chosenTenant = resolvedList.find((t) => t.slug === res.slug) ?? fallbackEntry;
      const cfg = getProfileConfig(sample.profile, {
        isLive: true,
        hasHanaSandbox: Boolean(chosenTenant.has_hana_sandbox),
      });

      setTenants(resolvedList);
      setActiveTenant(res.slug);
      navigate(cfg.defaultRoute);
      void queryClient.invalidateQueries();
      pushToast({
        tone: "ok",
        title: `Opened ${chosenTenant.legal_name || sample.companyName}`,
        detail: `${sample.category} sample workspace is ready to explore and edit.`,
      });
    } catch (err) {
      const formatted = formatApiError(err);
      setOnboardingError(
        formatted.message || `Could not open the ${sample.companyName} sample workspace.`,
      );
    } finally {
      setSeedingSample(null);
    }
  };

  if (mode === "auth") {
    return (
      <section
        className="welcome-shell"
        data-testid="welcome-auth-view"
        aria-label="Sign in to Bomcad"
        style={{ padding: "16px 0 40px" }}
      >
        <div className="welcome-auth-card">
          <div style={{ display: "flex", alignItems: "center", gap: 10 }}>
            <BrandCubeMark />
            <div>
              <h1 style={{ margin: 0, fontSize: "var(--text-lg)", fontWeight: 680 }}>
                {needsSetup ? createAccountLabel : "Sign In to Bomcad"}
              </h1>
              <p style={{ margin: "2px 0 0", fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                Engineering, operations, sales, and double-entry books in one workspace.
              </p>
            </div>
          </div>

          <div className="welcome-trust-banner">
            <Lock size={14} style={{ color: "var(--accent)", flexShrink: 0, marginTop: 1 }} />
            <span>
              {isMultiUserServer
                ? "Your team workspace is stored privately on your self-hosted server — export full backups anytime."
                : "Your workspace is stored privately on your computer — export your full records anytime."}
            </span>
          </div>

          <div className="segmented" role="tablist" aria-label="Authentication method">
            <button
              type="button"
              role="tab"
              aria-selected={authTab === "register"}
              className={authTab === "register" ? "active" : ""}
              onClick={() => {
                setAuthError(null);
                setAuthTab("register");
              }}
            >
              Create Account
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={authTab === "login"}
              className={authTab === "login" ? "active" : ""}
              onClick={() => {
                setAuthError(null);
                setAuthTab("login");
              }}
            >
              Sign In
            </button>
          </div>

          {authError && (
            <div className="banner banner-error" role="alert">
              {authError}
            </div>
          )}

          <form
            onSubmit={handleAuthSubmit}
            style={{ display: "flex", flexDirection: "column", gap: 10 }}
          >
            {authTab === "register" && (
              <div className="field">
                <label htmlFor="welcome-display-name">Your Name</label>
                <input
                  id="welcome-display-name"
                  className="input"
                  value={displayName}
                  onChange={(e) => setDisplayName(e.target.value)}
                  placeholder="Your Name"
                  autoComplete="name"
                  required
                />
              </div>
            )}
            <div className="field">
              <label htmlFor="welcome-email">Email</label>
              <input
                id="welcome-email"
                type="email"
                className="input"
                value={email}
                onChange={(e) => setEmail(e.target.value)}
                placeholder="you@company.com"
                autoComplete="email"
                required
              />
            </div>
            <div className="field">
              <label htmlFor="welcome-password">Password</label>
              <input
                id="welcome-password"
                type="password"
                className="input"
                value={password}
                onChange={(e) => setPassword(e.target.value)}
                placeholder={authTab === "register" ? "Choose a password" : "Enter your password"}
                autoComplete={authTab === "register" ? "new-password" : "current-password"}
                required
              />
            </div>

            <button
              type="submit"
              className="btn btn-primary"
              disabled={authBusy}
              style={{ marginTop: 4, justifyContent: "center", width: "100%", padding: "8px 14px" }}
            >
              <span>
                {authBusy
                  ? "Signing in…"
                  : authTab === "register"
                    ? createAccountLabel
                    : "Sign In"}
              </span>
              <ArrowRight size={14} />
            </button>
          </form>

          <details
            data-testid="welcome-token-disclosure"
            style={{
              borderTop: "1px solid var(--line-subtle)",
              paddingTop: 10,
              marginTop: 2,
            }}
          >
            <summary
              style={{
                display: "inline-flex",
                alignItems: "center",
                gap: 6,
                fontSize: "var(--text-xs)",
                color: "var(--text-secondary)",
                cursor: "pointer",
                userSelect: "none",
              }}
            >
              <KeyRound size={12} />
              <span>Have an access token?</span>
            </summary>
            <form
              onSubmit={handleTokenSubmit}
              style={{ display: "flex", flexDirection: "column", gap: 8, marginTop: 10 }}
            >
              <div className="field">
                <label htmlFor="welcome-bearer-token">Access Token</label>
                <input
                  id="welcome-bearer-token"
                  type="password"
                  className="input mono"
                  value={bearerToken}
                  onChange={(e) => setBearerToken(e.target.value)}
                  placeholder="Paste your access token (bct_… or bca_…)"
                  autoComplete="off"
                  required
                />
              </div>
              <button
                type="submit"
                className="btn"
                disabled={authBusy}
                style={{ justifyContent: "center", width: "100%", padding: "7px 12px" }}
              >
                <span>{authBusy ? "Signing in…" : "Connect with Token"}</span>
                <ArrowRight size={13} />
              </button>
            </form>
          </details>
        </div>
      </section>
    );
  }

  const isManufacturingProfile = MANUFACTURING_PROFILES.has(profile);
  const isFarmProfile = profile === "ag_farm";
  const activeQuickJump = isQuickJumpAllowedForProfile(quickJump, profile) ? quickJump : "default";

  return (
    <section
      className="welcome-shell"
      data-testid="welcome-onboarding-view"
      aria-label="Start Your Workspace"
      style={{ alignItems: "flex-start", padding: "4px 0 32px" }}
    >
      <div className="welcome-onboarding" style={{ gap: 10 }}>
        <div style={{ display: "flex", alignItems: "flex-start", justifyContent: "space-between", gap: 12, flexWrap: "wrap" }}>
          <div style={{ display: "flex", alignItems: "center", gap: 10 }}>
            <BrandCubeMark />
            <div>
              <div
                style={{
                  fontSize: "var(--text-xs)",
                  textTransform: "uppercase",
                  letterSpacing: "0.06em",
                  color: "var(--accent)",
                  fontWeight: 650,
                }}
              >
                Welcome{authUser?.display_name ? `, ${authUser.display_name}` : ""}
              </div>
              <h1 style={{ margin: "1px 0 0", fontSize: "var(--text-lg)", fontWeight: 700, lineHeight: 1.2 }}>
                Start Your Workspace
              </h1>
              <p style={{ margin: "2px 0 0", fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                {isMultiUserServer
                  ? "Each company is stored privately on your self-hosted server in its own database. Set up your own business or explore an interactive sample."
                  : "Each company is stored privately on your computer in its own file. Set up your own business or explore an interactive sample."}
              </p>
            </div>
          </div>
        </div>

        {onboardingError && (
          <div className="banner banner-error" role="alert">
            {onboardingError}
          </div>
        )}

        <div className="welcome-grid" style={{ gap: 12 }}>
          {/* Path 1: Create Your Own Business */}
          <div className="card">
            <div className="card-header" style={{ padding: "8px 12px" }}>
              <h2 className="card-title">
                <Building2 size={15} style={{ color: "var(--accent)", flexShrink: 0 }} />
                <span>Create Your Own Business</span>
              </h2>
              <span className="badge badge-neutral">Clean slate</span>
            </div>
            <div className="card-body" style={{ padding: "10px 12px" }}>
              <form
                onSubmit={handleCreateBusiness}
                style={{ display: "flex", flexDirection: "column", gap: 9 }}
              >
                <div className="field">
                  <div
                    style={{
                      display: "flex",
                      alignItems: "center",
                      justifyContent: "space-between",
                      gap: 8,
                    }}
                  >
                    <label htmlFor="onboarding-company-name">Company Name</label>
                    <button
                      type="button"
                      data-testid="onboarding-slug-toggle"
                      aria-expanded={showSlugField}
                      onClick={() => setShowSlugField((v) => !v)}
                      style={{
                        border: "none",
                        background: "transparent",
                        padding: 0,
                        fontSize: "var(--text-xs)",
                        color: "var(--text-secondary)",
                        cursor: "pointer",
                        textDecoration: "underline",
                        textUnderlineOffset: 2,
                      }}
                    >
                      {showSlugField ? "Hide workspace ID" : "Customize workspace ID (optional)"}
                    </button>
                  </div>
                  <input
                    id="onboarding-company-name"
                    className="input"
                    value={companyName}
                    onChange={(e) => {
                      setCompanyName(e.target.value);
                      if (!slugEdited) setCustomSlug(slugifyTenant(e.target.value));
                    }}
                    placeholder="e.g. Northstar Fabrication LLC"
                    required
                  />
                  {showSlugField && (
                    <div className="field" style={{ marginTop: 4 }}>
                      <label htmlFor="onboarding-slug">Workspace ID</label>
                      <input
                        id="onboarding-slug"
                        className="input mono"
                        value={customSlug}
                        onChange={(e) => {
                          setSlugEdited(true);
                          setCustomSlug(e.target.value);
                        }}
                        placeholder="northstar-fabrication"
                      />
                    </div>
                  )}
                </div>

                <div className="field">
                  <label>Business Type</label>
                  <div
                    style={{
                      display: "grid",
                      gridTemplateColumns: "repeat(auto-fit, minmax(200px, 1fr))",
                      gap: 6,
                    }}
                  >
                    {PROFILE_CHOICES.map((choice) => {
                      const active = profile === choice.id;
                      return (
                        <button
                          key={choice.id}
                          type="button"
                          data-testid={`onboarding-profile-${choice.id}`}
                          aria-pressed={active}
                          onClick={() => {
                            setProfile(choice.id);
                            if (!isQuickJumpAllowedForProfile(quickJump, choice.id)) {
                              setQuickJump("default");
                            }
                          }}
                          className={`sample-card${active ? " selected" : ""}`}
                          style={{ padding: "7px 9px", gap: 6, height: "100%" }}
                        >
                          <div style={{ minWidth: 0, flex: 1 }}>
                            <div style={{ fontWeight: 650, fontSize: "var(--text-sm)", lineHeight: 1.25 }}>
                              {choice.title}
                            </div>
                            <div
                              style={{
                                marginTop: 2,
                                fontSize: "var(--text-xs)",
                                color: "var(--text-secondary)",
                                lineHeight: 1.32,
                              }}
                            >
                              {choice.summary}
                            </div>
                          </div>
                          {active && (
                            <Check size={14} style={{ color: "var(--accent)", flexShrink: 0, marginTop: 1 }} />
                          )}
                        </button>
                      );
                    })}
                  </div>
                </div>

                <div className="field">
                  <label>Where to Start (Optional)</label>
                  <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
                    <button
                      type="button"
                      data-testid="quick-jump-default"
                      className={`btn${activeQuickJump === "default" ? " btn-primary" : ""}`}
                      style={{ minHeight: 28, padding: "4px 9px", fontSize: "var(--text-xs)" }}
                      onClick={() => setQuickJump("default")}
                    >
                      <span>Open Workspace</span>
                    </button>
                    {isManufacturingProfile && (
                      <>
                        <button
                          type="button"
                          data-testid="quick-jump-upload-cad"
                          className={`btn${activeQuickJump === "upload_cad" ? " btn-primary" : ""}`}
                          style={{ minHeight: 28, padding: "4px 9px", fontSize: "var(--text-xs)" }}
                          onClick={() => setQuickJump("upload_cad")}
                        >
                          <Box size={12} />
                          <span>Upload 3D CAD Files</span>
                        </button>
                        <button
                          type="button"
                          data-testid="quick-jump-import-mfg-csv"
                          className={`btn${activeQuickJump === "import_mfg_csv" ? " btn-primary" : ""}`}
                          style={{ minHeight: 28, padding: "4px 9px", fontSize: "var(--text-xs)" }}
                          onClick={() => setQuickJump("import_mfg_csv")}
                        >
                          <FileSpreadsheet size={12} />
                          <span>Import Parts / BOM / Stock CSV</span>
                        </button>
                      </>
                    )}
                    <button
                      type="button"
                      data-testid="quick-jump-import-books"
                      className={`btn${activeQuickJump === "import_books" ? " btn-primary" : ""}`}
                      style={{ minHeight: 28, padding: "4px 9px", fontSize: "var(--text-xs)" }}
                      onClick={() => setQuickJump("import_books")}
                    >
                      <FileSpreadsheet size={12} />
                      <span>
                        {isFarmProfile ? "Import PcMars / QuickBooks" : "Import Books / CSV"}
                      </span>
                    </button>
                  </div>
                </div>

                <button
                  type="submit"
                  className="btn btn-primary"
                  disabled={creatingBusiness || seedingSample !== null}
                  style={{ width: "100%", justifyContent: "center", padding: "8px 14px" }}
                >
                  <span>{creatingBusiness ? "Creating Workspace…" : "Create Business Workspace"}</span>
                  <ArrowRight size={14} />
                </button>
              </form>
            </div>
          </div>

          {/* Path 2: Explore a Sample Workspace */}
          <div className="card">
            <div className="card-header" style={{ padding: "8px 12px" }}>
              <h2 className="card-title">
                <Sparkles size={15} style={{ color: "var(--accent)", flexShrink: 0 }} />
                <span>Explore a Sample Workspace</span>
              </h2>
              <span className="badge badge-teal">Interactive sample</span>
            </div>
            <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 8, padding: "10px 12px" }}>
              <p style={{ margin: 0, fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                Open an editable sample workspace pre-filled with realistic accounts, transactions, and records. You can add your own company anytime from the workspace switcher.
              </p>

              <div style={{ display: "flex", flexDirection: "column", gap: 7 }}>
                {SAMPLE_WORKSPACES.map((sample) => {
                  const isBusy = seedingSample === sample.profile;
                  const sampleTitle = sample.cardTitle ?? `${sample.category} — ${sample.companyName}`;
                  return (
                    <button
                      key={sample.profile}
                      type="button"
                      className="sample-card"
                      style={{ padding: "8px 10px", gap: 8 }}
                      data-testid={`seed-sample-${sample.profile}`}
                      disabled={creatingBusiness || seedingSample !== null}
                      onClick={() => void handleSeedSample(sample)}
                    >
                      <div style={{ paddingTop: 2 }}>{sample.icon}</div>
                      <div style={{ minWidth: 0, flex: 1 }}>
                        <div
                          data-testid={`sample-card-header-${sample.profile}`}
                          style={{
                            display: "flex",
                            alignItems: "center",
                            justifyContent: "space-between",
                            gap: 8,
                            flexWrap: "nowrap",
                            minWidth: 0,
                          }}
                        >
                          <span
                            title={sampleTitle}
                            style={{
                              fontWeight: 650,
                              fontSize: "var(--text-sm)",
                              minWidth: 0,
                              overflow: "hidden",
                              textOverflow: "ellipsis",
                              whiteSpace: "nowrap",
                            }}
                          >
                            {sampleTitle}
                          </span>
                          <span
                            className="badge badge-neutral"
                            style={{ flexShrink: 0, whiteSpace: "nowrap" }}
                          >
                            {sample.highlights}
                          </span>
                        </div>
                        <div
                          style={{
                            marginTop: 2,
                            fontSize: "var(--text-xs)",
                            color: "var(--text-secondary)",
                            lineHeight: 1.35,
                          }}
                        >
                          {isBusy ? "Opening sample workspace…" : sample.detail}
                        </div>
                      </div>
                      <ArrowRight
                        size={14}
                        style={{ color: "var(--text-muted)", flexShrink: 0, marginTop: 2 }}
                      />
                    </button>
                  );
                })}
              </div>
            </div>
          </div>
        </div>
      </div>
    </section>
  );
}
