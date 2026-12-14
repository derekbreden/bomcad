import React, { useEffect, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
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

type AuthTab = "register" | "login" | "token";
type QuickJumpTarget = "default" | "import_books" | "upload_cad";

const PROFILE_CHOICES: Array<{
  id: BusinessProfile;
  title: string;
  summary: string;
}> = [
  {
    id: "hardware_d2c",
    title: "Hardware / D2C Maker",
    summary: "3D parts, BOM explosion, assembly builds, and landed-cost books.",
  },
  {
    id: "ag_farm",
    title: "Farm / Agriculture",
    summary: "Schedule F accounts, crop enterprises, equipment, and fuel tax credits.",
  },
  {
    id: "cnc_job_shop",
    title: "CNC Job Shop",
    summary: "G-code analysis, bar remnants, shop floor clocking, and quality certs.",
  },
  {
    id: "local_service",
    title: "Local Field Service",
    summary: "Recurring routes, Friday batch billing, and offline field visit logs.",
  },
  {
    id: "smb_general",
    title: "General Small Business",
    summary: "Double-entry books, invoices, bills, bank reconciliation, and CPA export.",
  },
  {
    id: "enterprise_mfg",
    title: "Multi-Plant Manufacturing",
    summary: "Multi-plant MRP II planning, finite capacity Gantt, and consolidated books.",
  },
];

const SAMPLE_WORKSPACES: Array<{
  profile: BusinessProfile;
  category: string;
  companyName: string;
  highlights: string;
  detail: string;
  icon: React.ReactNode;
}> = [
  {
    profile: "hardware_d2c",
    category: "Hardware Product",
    companyName: "Sunpulse Telemetry",
    highlights: "3D + BOM + Books",
    detail: "Interactive 3D enclosure, multi-level BOM, build orders, and product COGS.",
    icon: <Box size={16} style={{ color: "var(--accent)", flexShrink: 0 }} />,
  },
  {
    profile: "ag_farm",
    category: "Orchard & Farm",
    companyName: "Cedar Ridge Orchard",
    highlights: "Schedule F Books",
    detail: "Crop enterprises, equipment & loans, Form 4136 fuel credits, and CPA pack.",
    icon: <Sprout size={16} style={{ color: "var(--status-green)", flexShrink: 0 }} />,
  },
  {
    profile: "cnc_job_shop",
    category: "CNC Job Shop",
    companyName: "Redstone Precision",
    highlights: "3D + G-Code + Quality",
    detail: "Billet sizing, Haas/Fanuc toolpaths, bar remnants, and AS9102 inspection certs.",
    icon: <Cpu size={16} style={{ color: "var(--accent)", flexShrink: 0 }} />,
  },
  {
    profile: "local_service",
    category: "Field Service",
    companyName: "Sparkline Exterior",
    highlights: "Routes + Batch Billing",
    detail: "Recurring customer routes, 1-click Friday invoicing, and mobile visit capture.",
    icon: <Truck size={16} style={{ color: "var(--status-orange)", flexShrink: 0 }} />,
  },
  {
    profile: "enterprise_mfg",
    category: "Multi-Plant Mfg",
    companyName: "Midwest Hydraulic Controls",
    highlights: "MRP II + CM25",
    detail: "Multi-plant supply/demand, finite capacity dispatch, and consolidated books.",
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
    setAuthUser,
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
  const [profile, setProfile] = useState<BusinessProfile>("hardware_d2c");
  const [quickJump, setQuickJump] = useState<QuickJumpTarget>("default");
  const [creatingBusiness, setCreatingBusiness] = useState(false);
  const [seedingSample, setSeedingSample] = useState<BusinessProfile | null>(null);
  const [onboardingError, setOnboardingError] = useState<string | null>(null);

  useEffect(() => {
    setAuthTab(needsSetup ? "register" : "login");
  }, [needsSetup]);

  const hydrateAfterAuth = async () => {
    const me = await bomcadApi.authMe();
    const meEmail = me.email || me.user?.email || "";
    const meName = me.display_name || me.user?.display_name || meEmail || "Owner";

    let resolvedTenants: TenantSummary[] = [];
    try {
      const tenantRes = await bomcadApi.listTenants();
      resolvedTenants = Array.isArray(tenantRes.tenants) ? tenantRes.tenants : [];
    } catch {
      resolvedTenants = [];
    }

    setNeedsSetup(false);
    setIsLiveServerConnected(true);
    setAuthUser({ email: meEmail, display_name: meName });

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
      if (authTab === "token") {
        const cleanToken = bearerToken.trim();
        if (!cleanToken) {
          setAuthError("Paste a personal or agent access token to continue.");
          return;
        }
        setStoredBearerToken(cleanToken);
        await hydrateAfterAuth();
        pushToast({ tone: "ok", title: "Signed in with access token" });
        return;
      }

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
        title: authTab === "register" ? "Local owner account created" : "Signed in",
      });
    } catch (err) {
      const formatted = formatApiError(err);
      setAuthError(formatted.message || "Could not sign in. Please check your details and try again.");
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
      let targetDest: DestinationId = cfg.defaultRoute;
      if (quickJump === "import_books") {
        try {
          sessionStorage.setItem("bomcad.books.openQuickBooksImport", "1");
        } catch {
          // Ignore restricted storage contexts.
        }
        targetDest = "books.overview";
      } else if (quickJump === "upload_cad") {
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
        detail: `${sample.category} sample workspace is live and editable.`,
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
      <section className="welcome-shell" data-testid="welcome-auth-view" aria-label="Sign in to Bomcad">
        <div className="welcome-auth-card">
          <div style={{ display: "flex", alignItems: "center", gap: 10 }}>
            <BrandCubeMark />
            <div>
              <h1 style={{ margin: 0, fontSize: "var(--text-lg)", fontWeight: 680 }}>
                {needsSetup ? "Create Local Owner Account" : "Sign In to Bomcad"}
              </h1>
              <p style={{ margin: "2px 0 0", fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                Engineering, operations, and double-entry books in one workspace.
              </p>
            </div>
          </div>

          <div className="welcome-trust-banner">
            <Lock size={14} style={{ color: "var(--accent)", flexShrink: 0, marginTop: 1 }} />
            <span>
              Your data stays on your computer in open SQLite files — exportable anytime, zero lock-in.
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
            <button
              type="button"
              role="tab"
              aria-selected={authTab === "token"}
              className={authTab === "token" ? "active" : ""}
              onClick={() => {
                setAuthError(null);
                setAuthTab("token");
              }}
            >
              <KeyRound size={11} />
              <span>Access Token</span>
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
            {authTab === "token" ? (
              <div className="field">
                <label htmlFor="welcome-bearer-token">Access Token (bct_… or bca_…)</label>
                <input
                  id="welcome-bearer-token"
                  type="password"
                  className="input mono"
                  value={bearerToken}
                  onChange={(e) => setBearerToken(e.target.value)}
                  placeholder="Paste your scoped access token"
                  autoComplete="off"
                  required
                />
              </div>
            ) : (
              <>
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
              </>
            )}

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
                    ? "Create Local Owner Account"
                    : authTab === "token"
                      ? "Connect with Token"
                      : "Sign In"}
              </span>
              <ArrowRight size={14} />
            </button>
          </form>
        </div>
      </section>
    );
  }

  return (
    <section
      className="welcome-shell"
      data-testid="welcome-onboarding-view"
      aria-label="Start Your Workspace"
    >
      <div className="welcome-onboarding">
        <div style={{ display: "flex", alignItems: "flex-start", justifyContent: "space-between", gap: 14, flexWrap: "wrap" }}>
          <div style={{ display: "flex", alignItems: "center", gap: 12 }}>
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
              <h1 style={{ margin: "2px 0 0", fontSize: "var(--text-xl)", fontWeight: 700 }}>
                Start Your Workspace
              </h1>
              <p style={{ margin: "4px 0 0", fontSize: "var(--text-sm)", color: "var(--text-secondary)" }}>
                Each company lives in its own open SQLite file on your computer. Set up your own business or explore a live interactive sample.
              </p>
            </div>
          </div>
        </div>

        {onboardingError && (
          <div className="banner banner-error" role="alert">
            {onboardingError}
          </div>
        )}

        <div className="welcome-grid">
          {/* Path 1: Create Your Own Business */}
          <div className="card">
            <div className="card-header">
              <h2 className="card-title">
                <Building2 size={15} style={{ color: "var(--accent)", flexShrink: 0 }} />
                <span>Create Your Own Business</span>
              </h2>
              <span className="badge badge-neutral">Clean slate</span>
            </div>
            <div className="card-body">
              <form
                onSubmit={handleCreateBusiness}
                style={{ display: "flex", flexDirection: "column", gap: 12 }}
              >
                <div className="field">
                  <label htmlFor="onboarding-company-name">Company Name</label>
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
                </div>

                {companyName.trim().length > 0 && (
                  <div className="field">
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
                      required
                    />
                  </div>
                )}

                <div className="field">
                  <label>Business Type</label>
                  <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                    {PROFILE_CHOICES.map((choice) => {
                      const active = profile === choice.id;
                      return (
                        <button
                          key={choice.id}
                          type="button"
                          data-testid={`onboarding-profile-${choice.id}`}
                          aria-pressed={active}
                          onClick={() => setProfile(choice.id)}
                          className={`sample-card${active ? " selected" : ""}`}
                        >
                          <div style={{ minWidth: 0, flex: 1 }}>
                            <div style={{ fontWeight: 650, fontSize: "var(--text-sm)" }}>
                              {choice.title}
                            </div>
                            <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                              {choice.summary}
                            </div>
                          </div>
                          {active && (
                            <Check size={15} style={{ color: "var(--accent)", flexShrink: 0 }} />
                          )}
                        </button>
                      );
                    })}
                  </div>
                </div>

                <div className="field">
                  <label>First Step After Creating (Optional)</label>
                  <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
                    <button
                      type="button"
                      className={`btn${quickJump === "default" ? " btn-primary" : ""}`}
                      onClick={() => setQuickJump("default")}
                    >
                      <span>Open Workspace</span>
                    </button>
                    <button
                      type="button"
                      className={`btn${quickJump === "import_books" ? " btn-primary" : ""}`}
                      onClick={() => setQuickJump("import_books")}
                    >
                      <FileSpreadsheet size={13} />
                      <span>Import QuickBooks / Bank CSV</span>
                    </button>
                    <button
                      type="button"
                      className={`btn${quickJump === "upload_cad" ? " btn-primary" : ""}`}
                      onClick={() => setQuickJump("upload_cad")}
                    >
                      <Box size={13} />
                      <span>Upload 3D CAD Files</span>
                    </button>
                  </div>
                </div>

                <button
                  type="submit"
                  className="btn btn-primary"
                  disabled={creatingBusiness || seedingSample !== null}
                  style={{ width: "100%", justifyContent: "center", padding: "9px 14px" }}
                >
                  <span>{creatingBusiness ? "Creating Workspace…" : "Create Business Workspace"}</span>
                  <ArrowRight size={14} />
                </button>
              </form>
            </div>
          </div>

          {/* Path 2: Try a Live Interactive Sample in 1 Click */}
          <div className="card">
            <div className="card-header">
              <h2 className="card-title">
                <Sparkles size={15} style={{ color: "var(--accent)", flexShrink: 0 }} />
                <span>Try a Live Interactive Sample in 1 Click</span>
              </h2>
              <span className="badge badge-teal">Real SQLite data</span>
            </div>
            <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 10 }}>
              <p style={{ margin: 0, fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                Seeds a real persisted workspace with accounts, parts, and orders so you can click around right away. Add your own company anytime from the top-left switcher.
              </p>

              <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
                {SAMPLE_WORKSPACES.map((sample) => {
                  const isBusy = seedingSample === sample.profile;
                  return (
                    <button
                      key={sample.profile}
                      type="button"
                      className="sample-card"
                      data-testid={`seed-sample-${sample.profile}`}
                      disabled={creatingBusiness || seedingSample !== null}
                      onClick={() => void handleSeedSample(sample)}
                    >
                      <div style={{ paddingTop: 2 }}>{sample.icon}</div>
                      <div style={{ minWidth: 0, flex: 1 }}>
                        <div
                          style={{
                            display: "flex",
                            alignItems: "center",
                            justifyContent: "space-between",
                            gap: 8,
                            flexWrap: "wrap",
                          }}
                        >
                          <span style={{ fontWeight: 650, fontSize: "var(--text-sm)" }}>
                            {sample.category} — {sample.companyName}
                          </span>
                          <span className="badge badge-neutral">{sample.highlights}</span>
                        </div>
                        <div
                          style={{
                            marginTop: 2,
                            fontSize: "var(--text-xs)",
                            color: "var(--text-secondary)",
                          }}
                        >
                          {isBusy ? "Setting up live sample workspace…" : sample.detail}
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
