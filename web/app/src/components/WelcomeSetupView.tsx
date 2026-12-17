import { resolveRouteTarget } from "../lib/routing";
import { emitNavHints } from "../lib/navHints";
import { useOpenCompany } from "../state/useOpenCompany";
import { requestedStart, startsFor, startQuery, studioFor, sampleCompanies, studios, type SampleProfile, type Start } from "../lib/studios";
import { StudioIcon } from "./StudioIcon";
import { useServerStatus } from "../api/useServerStatus";
import { forgetInvitation, invitation } from "../lib/invitation";
import { supportAddress } from "./WriteToDerek";
import React, { useEffect, useRef, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { ArrowLeft, ArrowRight, Box, Building2, Cpu, Factory, KeyRound, ShoppingBasket, Sprout, Truck } from "lucide-react";
import { bomcadApi, formatApiError, getStoredBearerToken, setStoredBearerToken } from "../api/client";
import { BUSINESS_TYPES } from "../lib/businessTypes";
import { slugifyTenant } from "../lib/format";
import { returnPage } from "../lib/returnPage";
import { hasSalesWorkspaceCopy, salesWorkspaceTenant } from "../lib/salesWorkspaceTransfer";
import { hasExplicitInitialRoute, useAppState } from "../state/AppStateContext";
import { YourNameField } from "./YourNameField";
import { ModelPreview } from "../areas/engineering/ModelPreview";
import { previewFormats } from "../areas/engineering/modelFile";
import type { BusinessProfile, TenantSummary } from "../types/domain";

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
    profile: "smb_general",
    detail: "A bicycle shop with shelf stock, counter sales, paid receipts and returns.",
    icon: <ShoppingBasket size={16} style={{ color: "var(--accent-ink)" }} />,
  },
  {
    profile: "enterprise_mfg",
    detail: "A manufacturer with two plants: sales orders, planning, purchasing and consolidated books.",
    icon: <Factory size={16} style={{ color: "var(--status-blue-ink)" }} />,
  },
];

const starts = studios.flatMap(startsFor);
const firstTasks = ["estimate-billing", "quotes", "billing", "books", "inventory", "cad", "tickets", "bom"]
  .flatMap(id => starts.filter(start => start.id === id));

export function WelcomeSetupView({ mode }: WelcomeSetupViewProps) {
  const queryClient = useQueryClient();
  const {
    authUser,
    theme,
    needsSetup,
    setNeedsSetup,
    hydrateAuthSession,
    setIsLiveServerConnected,
    setTenants,
    activeTenant,
    setActiveTenant,
    navigate,
  } = useAppState();

  const [authForm, setAuthForm] = useState<AuthForm>(needsSetup ? "register" : "login");
  const [displayName, setDisplayName] = useState("");
  const [email, setEmail] = useState("");
  const [password, setPassword] = useState("");
  const [bearerToken, setBearerToken] = useState(() => getStoredBearerToken() ?? "");
  const [authBusy, setAuthBusy] = useState(false);
  const [authError, setAuthError] = useState<string | null>(null);

  const [path, setPath] = useState<StartPath>("choose");
  const modelAction = useRef<HTMLButtonElement>(null);
  const modelPicker = useRef<HTMLInputElement>(null);
  const [model, setModel] = useState<File>();
  const [companyName, setCompanyName] = useState("");
  const [first, setFirst] = useState(() => requestedStart(new URLSearchParams(window.location.search)));
  const [invoiceSetup, setInvoiceSetup] = useState<"short" | "full">();
  const [chosenProfile, setProfile] = useState<BusinessProfile>();
  const serviceStart = first?.page === "work.jobs" || first?.id === "field" ||
    first?.id === "estimate-billing" || hasSalesWorkspaceCopy();
  const profile = chosenProfile ?? (serviceStart ? "local_service" : "smb_general");
  const [openingStudio, setOpeningStudio] = useState<string>();
  const [creating, setCreating] = useState(false);
  const [openingSample, setOpeningSample] = useState<BusinessProfile | null>(null);
  const [startError, setStartError] = useState<string | null>(null);

  const serverStatusQuery = useServerStatus();
  const hosted = Boolean(serverStatusQuery.data?.hosted);
  const authMode = String(serverStatusQuery.data?.auth_mode ?? "").trim().toLowerCase();
  const teamServer =
    (authMode !== "" && authMode !== "local_single_owner") || serverStatusQuery.data?.loopback_enabled === false;
  const canOpenLocalModel = authUser?.localOwner === true && !hosted && !teamServer;
  const invoiceNameOnly = invoiceSetup === "short" && first?.id === "billing" && chosenProfile === undefined
    && authMode === "local_single_owner" && !hosted && !teamServer;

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
      const requested = salesWorkspaceTenant() ?? activeTenant;
      const chosen = companies.find(t => t.slug === requested) ?? companies[0];
      setActiveTenant(chosen.slug);
      if (!hasExplicitInitialRoute()) {
        navigate(returnPage(chosen, me));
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

  const openCompany = useOpenCompany();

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
      const explicit = resolveRouteTarget(new URLSearchParams(window.location.search).get("route"));
      const resume = explicit.destination && (!first || explicit.destination === first.page);
      const hints = resume ? explicit.navHints : first?.page === "work.issues"
        ? { "bomcad.issues.firstProjectStart": first.id }
        : first && resolveRouteTarget(first.route).navHints;
      if (hints) emitNavHints(hints);
      await openCompany(entry, resume ? explicit.destination : first?.page);
    } catch (err) {
      setStartError(formatApiError(err).message || `Bomcad couldn't create ${name}.`);
    } finally {
      setCreating(false);
    }
  };

  const handleOpenSample = async (profile: SampleProfile, start?: Start) => {
    const { name } = sampleCompanies[profile];
    setOpeningStudio(start?.id);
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
      const hints = start && resolveRouteTarget(start.route).navHints;
      if (hints) emitNavHints(hints);
      await openCompany(entry, start?.page);
    } catch (err) {
      setStartError(formatApiError(err).message || `Bomcad couldn't open ${name}.`);
    } finally {
      setOpeningSample(null);
      setOpeningStudio(undefined);
    }
  };

  if (mode === "auth") {
    const firstPerson = hosted ? Boolean(invitation) : needsSetup;
    const acceptingInvitation = hosted && invitation && authForm === "register";
    const heading = acceptingInvitation ? "Choose your password" : firstPerson && !hosted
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

          {acceptingInvitation && <p>Enter the email address that received the link.</p>}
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
              <span>{authBusy ? "Signing in…" : acceptingInvitation ? "Save password and sign in" : authForm === "register" ? "Create account" : "Sign in"}</span>
              <ArrowRight size={14} />
            </button>
          </form>

          {hosted && invitation && <button type="button" className="btn-link" onClick={() => {
            setAuthError(null);
            setAuthForm(authForm === "register" ? "login" : "register");
          }}>{acceptingInvitation ? "Already set a password? Sign in" : "Use this invitation"}</button>}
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

  const hostedSample = (first && studioFor(first.page)) ?? studios.find(entry => entry.sample === profile) ?? studios[2];
  const where = teamServer ? "Each company is kept on this server." : "Each company is kept in its own file on this computer.";
  const title = path === "own" ? first?.action ?? "Your company" : path === "sample" ? "Try sample records" : "Start with your own records";

  return (
    <section className="welcome-shell welcome-start" data-testid="welcome-onboarding-view" aria-labelledby="welcome-start-title">
      <div className="welcome-onboarding">
        {!hosted && path !== "choose" && (
          <button type="button" className="btn-link welcome-back" data-testid="onboarding-back" onClick={() => setPath("choose")}>
            <ArrowLeft size={13} />
            <span>Back</span>
          </button>
        )}
        <h1 className="welcome-title" id="welcome-start-title">{title}</h1>

        {startError && (
          <div className="banner banner-error" role="alert">
            {startError}
          </div>
        )}

        {path === "choose" && (
          <>
            {authUser && !authUser.display_name && <YourNameField />}
            <div className="welcome-first-tasks">
              {firstTasks.map(start => {
                const opensModel = start.id === "cad" && canOpenLocalModel;
                return (
                  <button type="button" key={start.id} className="sample-card" ref={opensModel ? modelAction : undefined}
                    onClick={() => {
                      if (opensModel) {
                        modelPicker.current?.click();
                        return;
                      }
                      setFirst(start);
                      setInvoiceSetup(start.id === "billing" ? "short" : undefined);
                      setPath("own");
                    }}>
                    <StudioIcon id={studioFor(start.page)?.id ?? "bom"} size={30} />
                    <span>{start.action}</span>
                    <ArrowRight size={15} />
                  </button>
                );
              })}
              {canOpenLocalModel && (
                <input type="file" ref={modelPicker} accept={previewFormats} hidden aria-label="Open a model on this device"
                  onChange={event => {
                    const file = event.currentTarget.files?.[0];
                    if (file) setModel(file);
                    event.currentTarget.value = "";
                  }} />
              )}
            </div>
            <div className="welcome-start-links">
              <button type="button" className="btn-link" data-testid="onboarding-choice-own" onClick={() => {
                setInvoiceSetup(undefined);
                setPath("own");
              }}>
                <Building2 size={15} /> Set up a company
              </button>
              <button type="button" className="btn-link" data-testid="onboarding-choice-sample" onClick={() => setPath("sample")}>
                Try sample records <ArrowRight size={15} />
              </button>
            </div>
            <p className="welcome-note">{where}</p>
            {model && <ModelPreview file={model} theme={theme} choosePart onClose={() => {
              setModel(undefined);
              modelAction.current?.focus();
            }} />}
          </>
        )}

        {path === "own" && (
          <form onSubmit={handleCreateCompany} className="welcome-form welcome-own">
            {hosted && (
              <a className="hosted-try" target="_blank" rel="noopener noreferrer" referrerPolicy="no-referrer"
                href={`https://bomcad.com/try/${startQuery(hostedSample.id, first)}`}>
                <StudioIcon id={hostedSample.id} />
                <span><strong>Try {first?.label ?? hostedSample.title} with sample data</strong>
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
            {!invoiceNameOnly && (
              <>
                <div className="field">
                  <label htmlFor="first-studio">Open in</label>
                  <select id="first-studio" className="select" value={first?.id ?? ""} autoFocus={invoiceSetup === "full"}
                    onChange={e => setFirst(starts.find(start => start.id === e.target.value))}>
                    <option value="">Choose for my business</option>
                    {studios.map(studio => (
                      <optgroup key={studio.id} label={studio.title}>
                        {startsFor(studio).map(start => <option key={start.id} value={start.id}>{start.label}</option>)}
                      </optgroup>
                    ))}
                  </select>
                </div>
                <div className="field">
                  <label htmlFor="onboarding-business-type">Business type</label>
                  <select id="onboarding-business-type" className="select" value={profile}
                    onChange={e => setProfile(BUSINESS_TYPES.find(type => type.id === e.target.value)?.id)}>
                    {BUSINESS_TYPES.map(type => <option key={type.id} value={type.id}>{type.title}</option>)}
                  </select>
                </div>
              </>
            )}
            <button
              type="submit"
              className="btn btn-primary welcome-submit"
              disabled={creating || !companyName.trim()}
            >
              <span>{creating ? "Creating…" : invoiceNameOnly ? "Continue to invoices" : "Create company"}</span>
              <ArrowRight size={14} />
            </button>
            {invoiceNameOnly && (
              <div className="welcome-start-links">
                <button type="button" className="btn-link" onClick={() => setInvoiceSetup("full")}>
                  Company setup
                </button>
              </div>
            )}
          </form>
        )}

        {path === "sample" && (
          <>
            <div className="welcome-choices">
              {studios.map(studio => (
                <div className="welcome-studio" key={studio.id}>
                  <strong><StudioIcon id={studio.id} size={34} />{studio.title}</strong>
                  <div>
                    {startsFor(studio).map(start => (
                      <button type="button" className="btn-link" key={start.id}
                        data-testid={start.id === studio.id ? `open-studio-${studio.id}` : `open-start-${start.id}`}
                        disabled={openingSample !== null} onClick={() => void handleOpenSample(start.sample, start)}>
                        {openingStudio === start.id ? "Opening…" : start.label}
                      </button>
                    ))}
                  </div>
                </div>
              ))}
            </div>
            <details className="welcome-companies">
              <summary>Browse sample companies</summary>
              <div className="welcome-samples">
                {SAMPLES.map(sample => (
                  <button type="button" className="sample-card" key={sample.profile}
                    data-testid={`seed-sample-${sample.profile}`} disabled={openingSample !== null}
                    onClick={() => void handleOpenSample(sample.profile)}>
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
            </details>
          </>
        )}
      </div>
    </section>
  );
}
