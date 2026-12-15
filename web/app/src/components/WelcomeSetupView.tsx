import { findStudio, sampleCompanies, studios, type SampleProfile, type StudioId } from "../lib/studios";
import { StudioIcon } from "./StudioIcon";
import { useServerStatus } from "../api/useServerStatus";
import { forgetInvitation, invitation } from "../lib/invitation";
import { supportAddress } from "./WriteToDerek";
import React, { useEffect, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { ArrowLeft, ArrowRight, Box, Building2, Cpu, Factory, KeyRound, Sprout, Truck } from "lucide-react";
import { bomcadApi, formatApiError, getStoredBearerToken, setStoredBearerToken } from "../api/client";
import { BUSINESS_TYPES } from "../lib/businessTypes";
import { slugifyTenant } from "../lib/format";
import { getProfileConfig } from "../lib/profiles";
import { hasExplicitInitialRoute, useAppState } from "../state/AppStateContext";
import { YourNameField } from "./YourNameField";
import type { BusinessProfile, DestinationId, TenantSummary } from "../types/domain";

export interface WelcomeSetupViewProps {
  mode: "auth" | "onboarding";
}

type AuthForm = "register" | "login";
type StartPath = "choose" | "own" | "sample";

const SAMPLES: Array<{ profile: SampleProfile; detail: string; icon: React.ReactNode }> = [
  {
    profile: "hardware_d2c",
    detail: "A hardware product: its 3D assembly, bill of materials, build orders and product costs.",
    icon: <Box size={16} style={{ color: "var(--accent-ink)" }} />,
  },
  {
    profile: "ag_farm",
    detail: "A farm: checkbook, grain sales, equipment and loans, fuel credits and Schedule F.",
    icon: <Sprout size={16} style={{ color: "var(--status-green)" }} />,
  },
  {
    profile: "cnc_job_shop",
    detail: "A CNC job shop: quotes, toolpaths, bar remnants and inspection certificates.",
    icon: <Cpu size={16} style={{ color: "var(--accent-ink)" }} />,
  },
  {
    profile: "local_service",
    detail: "A field service company: routes, Friday batch invoicing and visits from a phone.",
    icon: <Truck size={16} style={{ color: "var(--status-orange)" }} />,
  },
  {
    profile: "enterprise_mfg",
    detail: "A manufacturer with two plants: sales orders, planning, purchasing and consolidated books.",
    icon: <Factory size={16} style={{ color: "var(--status-blue-ink)" }} />,
  },
];

export function WelcomeSetupView({ mode }: WelcomeSetupViewProps) {
  const queryClient = useQueryClient();
  const {
    authUser,
    needsSetup,
    setNeedsSetup,
    hydrateAuthSession,
    setIsLiveServerConnected,
    setTenants,
    activeTenant,
    setActiveTenant,
    navigate,
    pushToast,
  } = useAppState();

  const [authForm, setAuthForm] = useState<AuthForm>(needsSetup ? "register" : "login");
  const [displayName, setDisplayName] = useState("");
  const [email, setEmail] = useState("");
  const [password, setPassword] = useState("");
  const [bearerToken, setBearerToken] = useState(() => getStoredBearerToken() ?? "");
  const [authBusy, setAuthBusy] = useState(false);
  const [authError, setAuthError] = useState<string | null>(null);

  const [path, setPath] = useState<StartPath>("choose");
  const [companyName, setCompanyName] = useState("");
  const [firstStudio, setFirstStudio] = useState(() => findStudio(new URLSearchParams(window.location.search).get("studio")));
  const [profile, setProfile] = useState<BusinessProfile>(firstStudio?.sample ?? "smb_general");
  const [openingStudio, setOpeningStudio] = useState<StudioId>();
  const [creating, setCreating] = useState(false);
  const [openingSample, setOpeningSample] = useState<BusinessProfile | null>(null);
  const [startError, setStartError] = useState<string | null>(null);

  const serverStatusQuery = useServerStatus();
  const hosted = Boolean(serverStatusQuery.data?.hosted);
  const authMode = String(serverStatusQuery.data?.auth_mode ?? "").trim().toLowerCase();
  const teamServer =
    (authMode !== "" && authMode !== "local_single_owner") || serverStatusQuery.data?.loopback_enabled === false;

  useEffect(() => {
    setAuthForm((hosted ? invitation : needsSetup) ? "register" : "login");
  }, [needsSetup, hosted]);

  useEffect(() => {
    if (hosted && path === "choose") setPath("own");
  }, [hosted, path]);

  const hydrateAfterAuth = async () => {
    const me = await bomcadApi.authMe();
    let companies: TenantSummary[] = [];
    try {
      const res = await bomcadApi.listTenants();
      companies = Array.isArray(res.tenants) ? res.tenants : [];
    } catch {
      companies = [];
    }
    setNeedsSetup(false);
    setIsLiveServerConnected(true);
    hydrateAuthSession(me);
    if (companies.length > 0) {
      setTenants(companies);
      const chosen = companies.find((t) => t.slug === activeTenant) ?? companies[0];
      setActiveTenant(chosen.slug);
      if (!hasExplicitInitialRoute()) {
        navigate(
          getProfileConfig(chosen.business_profile, { isLive: true, hasHanaSandbox: Boolean(chosen.has_hana_sandbox) })
            .defaultRoute,
        );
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
      if (authForm === "register") {
        await bomcadApi.register(cleanEmail, displayName.trim() || cleanEmail.split("@")[0], password, invitation);
        forgetInvitation();
      } else {
        await bomcadApi.login(cleanEmail, password);
      }
      await hydrateAfterAuth();
    } catch (err) {
      setAuthError(formatApiError(err).message || "That email and password didn't work.");
    } finally {
      setAuthBusy(false);
    }
  };

  const handleTokenSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    setAuthBusy(true);
    setAuthError(null);
    try {
      setStoredBearerToken(bearerToken.trim());
      await hydrateAfterAuth();
    } catch (err) {
      setAuthError(formatApiError(err).message || "That access token didn't work.");
    } finally {
      setAuthBusy(false);
    }
  };

  const openCompany = (companies: TenantSummary[], slug: string, companyProfile: BusinessProfile, hana: boolean, start?: DestinationId) => {
    setTenants(companies);
    setActiveTenant(slug);
    navigate(start ?? getProfileConfig(companyProfile, { isLive: true, hasHanaSandbox: hana }).defaultRoute);
    void queryClient.invalidateQueries();
  };

  const listWith = async (entry: TenantSummary): Promise<TenantSummary[]> => {
    try {
      const res = await bomcadApi.listTenants();
      const list = Array.isArray(res.tenants) ? res.tenants : [];
      return list.some((t) => t.slug === entry.slug) ? list : [...list, entry];
    } catch {
      return [entry];
    }
  };

  const handleCreateCompany = async (e: React.FormEvent) => {
    e.preventDefault();
    const name = companyName.trim();
    setCreating(true);
    setStartError(null);
    try {
      const created = await bomcadApi.createTenant({
        slug: slugifyTenant(name),
        legal_name: name,
        company_code: "US01",
        business_profile: profile,
        currency: "USD",
        fiscal_year_start_month: 1,
        country_iso2: "US",
      });
      const entry = { ...created.health, slug: created.slug, legal_name: name, business_profile: profile } as TenantSummary;
      openCompany(await listWith(entry), created.slug, profile, false, firstStudio?.pages[0]);
      pushToast({ tone: "ok", title: `${name} is ready` });
    } catch (err) {
      setStartError(formatApiError(err).message || `Bomcad couldn't create ${name}.`);
    } finally {
      setCreating(false);
    }
  };

  const handleOpenSample = async (profile: SampleProfile, studio?: typeof studios[number]) => {
    const { name } = sampleCompanies[profile];
    setOpeningStudio(studio?.id);
    setOpeningSample(profile);
    setStartError(null);
    try {
      const res = await bomcadApi.seedSampleTenant({ sample: profile, reuse_existing: true });
      const entry = {
        ...res.health,
        slug: res.slug,
        legal_name: res.legal_name ?? res.health?.legal_name ?? name,
        business_profile: res.business_profile ?? res.health?.business_profile ?? profile,
      } as TenantSummary;
      const list = await listWith(entry);
      const opened = list.find((t) => t.slug === res.slug) ?? entry;
      openCompany(list, res.slug, profile, Boolean(opened.has_hana_sandbox), studio?.pages[0]);
      pushToast({ tone: "ok", title: `Opened ${opened.legal_name || name}` });
    } catch (err) {
      setStartError(formatApiError(err).message || `Bomcad couldn't open ${name}.`);
    } finally {
      setOpeningSample(null);
      setOpeningStudio(undefined);
    }
  };

  if (mode === "auth") {
    const firstPerson = hosted ? Boolean(invitation) : needsSetup;
    const heading = hosted && invitation ? "Choose your password" : firstPerson
      ? teamServer
        ? "Create the administrator account"
        : "Create your account"
      : authForm === "register"
        ? "Create an account"
        : "Sign in to Bomcad";
    return (
      <section className="welcome-shell" data-testid="welcome-auth-view" aria-label={heading}>
        <div className="welcome-auth-card">
          <h1 className="welcome-title">{heading}</h1>

          {authError && (
            <div className="banner banner-error" role="alert">
              {authError}
            </div>
          )}

          {hosted && invitation && <p>Enter the email address that received the link.</p>}
          <form onSubmit={handleAuthSubmit} className="welcome-form">
            {authForm === "register" && (
              <div className="field">
                <label htmlFor="welcome-display-name">Your name</label>
                <input
                  id="welcome-display-name"
                  className="input"
                  value={displayName}
                  onChange={(e) => setDisplayName(e.target.value)}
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
                autoComplete={authForm === "register" ? "new-password" : "current-password"}
                required
              />
            </div>
            <button type="submit" className="btn btn-primary welcome-submit" disabled={authBusy}>
              <span>{authBusy ? "Signing in…" : hosted && invitation ? "Save password and sign in" : authForm === "register" ? "Create account" : "Sign in"}</span>
              <ArrowRight size={14} />
            </button>
          </form>

          {!firstPerson && (
            <div className="welcome-foot">
              {hosted ? (
                <a href={`mailto:${supportAddress}?subject=Bomcad%20sign-in%20help`}>Ask Derek for a new sign-in link</a>
              ) : <button
                type="button"
                className="btn-link"
                onClick={() => {
                  setAuthError(null);
                  setAuthForm(authForm === "register" ? "login" : "register");
                }}
              >
                {authForm === "register" ? "Already have an account? Sign in" : "New here? Create an account"}
              </button>}
              <details data-testid="welcome-token-disclosure">
                <summary>
                  <KeyRound size={12} />
                  <span>Sign in with an access token</span>
                </summary>
                <form onSubmit={handleTokenSubmit} className="welcome-form" style={{ marginTop: 10 }}>
                  <div className="field">
                    <label htmlFor="welcome-bearer-token">Access token</label>
                    <input
                      id="welcome-bearer-token"
                      type="password"
                      className="input mono"
                      value={bearerToken}
                      onChange={(e) => setBearerToken(e.target.value)}
                      autoComplete="off"
                      required
                    />
                  </div>
                  <button type="submit" className="btn welcome-submit" disabled={authBusy}>
                    <span>{authBusy ? "Signing in…" : "Sign in"}</span>
                  </button>
                </form>
              </details>
            </div>
          )}
        </div>
      </section>
    );
  }

  const hostedSample = firstStudio ?? studios.find(entry => entry.sample === profile) ?? studios[2];
  const where = teamServer ? "Each company is kept on this server." : "Each company is kept in its own file on this computer.";

  return (
    <section className="welcome-shell welcome-start" data-testid="welcome-onboarding-view" aria-label="Start with your company or a sample">
      <div className="welcome-onboarding">
        {!hosted && path !== "choose" && (
          <button type="button" className="btn-link welcome-back" data-testid="onboarding-back" onClick={() => setPath("choose")}>
            <ArrowLeft size={13} />
            <span>Back</span>
          </button>
        )}
        <h1 className="welcome-title">
          {path === "own" ? "Your company" : path === "sample" ? "Open a sample company" : "Start with your company or a sample"}
        </h1>

        {startError && (
          <div className="banner banner-error" role="alert">
            {startError}
          </div>
        )}

        {path === "choose" && (
          <>
            {authUser && !authUser.display_name && <YourNameField />}
            <button type="button" className="welcome-own-start" disabled={openingSample !== null}
              data-testid="onboarding-choice-own" onClick={() => setPath("own")}>
              <Building2 size={22} />
              <span><strong>Your company</strong><small>Start with your own records</small></span>
              <ArrowRight size={18} />
            </button>
            <div className="welcome-studio-header">
              <strong>Try a studio with sample data</strong>
              <button type="button" className="btn-link" data-testid="onboarding-choice-sample"
                disabled={openingSample !== null} onClick={() => setPath("sample")}>Browse companies</button>
            </div>
            <div className="welcome-choices">
              {studios.map(studio => (
                <button className="studio-option" type="button" key={studio.id}
                  data-testid={`open-studio-${studio.id}`} disabled={openingSample !== null}
                  onClick={() => void handleOpenSample(studio.sample, studio)}>
                  <StudioIcon id={studio.id} size={44} />
                  <span>{studio.title}<small>{openingStudio === studio.id ? "Opening…" : studio.task}</small></span>
                </button>
              ))}
            </div>
            <p className="welcome-note">{where}</p>
          </>
        )}

        {path === "own" && (
          <form onSubmit={handleCreateCompany} className="welcome-form welcome-own">
            {hosted && (
              <a className="welcome-own-start hosted-try" target="_blank" rel="noopener noreferrer" referrerPolicy="no-referrer"
                href={`https://bomcad.com/try/?studio=${hostedSample.id}`}>
                <StudioIcon id={hostedSample.id} />
                <span><strong>Try {hostedSample.title} with sample data</strong>
                  <small>Opens separately from your company</small></span>
                <ArrowRight size={16} />
              </a>
            )}
            <div className="field">
              <label htmlFor="onboarding-company-name">Company name</label>
              <input
                id="onboarding-company-name"
                className="input"
                value={companyName}
                onChange={(e) => setCompanyName(e.target.value)}
                autoComplete="organization"
                required
                autoFocus
              />
            </div>
            <div className="field">
              <label htmlFor="first-studio">Open in</label>
              <select id="first-studio" className="select" value={firstStudio?.id ?? ""}
                onChange={e => setFirstStudio(findStudio(e.target.value))}>
                <option value="">Choose for my business</option>
                {studios.map(studio => (
                  <option key={studio.id} value={studio.id}>{studio.title} · {studio.task}</option>
                ))}
              </select>
            </div>
            <fieldset className="field welcome-types">
              <legend>What it does</legend>
              {BUSINESS_TYPES.map((type) => (
                <button
                  key={type.id}
                  type="button"
                  role="radio"
                  aria-checked={profile === type.id}
                  data-testid={`onboarding-profile-${type.id}`}
                  className={profile === type.id ? "sample-card selected" : "sample-card"}
                  onClick={() => setProfile(type.id)}
                >
                  <span className="welcome-choice-title">{type.title}</span>
                  <span className="welcome-choice-detail">{type.summary}</span>
                </button>
              ))}
            </fieldset>
            <button
              type="submit"
              className="btn btn-primary welcome-submit"
              disabled={creating || !companyName.trim()}
            >
              <span>{creating ? "Creating…" : "Create company"}</span>
              <ArrowRight size={14} />
            </button>
          </form>
        )}

        {path === "sample" && (
          <div className="welcome-samples">
            {SAMPLES.map((sample) => (
              <button
                key={sample.profile}
                type="button"
                className="sample-card"
                data-testid={`seed-sample-${sample.profile}`}
                disabled={openingSample !== null}
                onClick={() => void handleOpenSample(sample.profile)}
              >
                <span className="welcome-sample-icon">{sample.icon}</span>
                <span className="welcome-sample-text">
                  <span className="welcome-choice-title">{sampleCompanies[sample.profile].name}</span>
                  <span className="welcome-choice-detail">
                    {openingSample === sample.profile ? "Opening…" : sample.detail}
                  </span>
                </span>
                <ArrowRight size={14} style={{ color: "var(--ink-muted)", flexShrink: 0 }} />
              </button>
            ))}
          </div>
        )}
      </div>
    </section>
  );
}
