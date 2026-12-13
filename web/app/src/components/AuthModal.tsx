import React, { useEffect, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Check, Copy, KeyRound, LogOut, Plus, ShieldCheck, Trash2, X } from "lucide-react";
import {
  apiRequest,
  bomcadApi,
  formatApiError,
  getStoredBearerToken,
  setStoredBearerToken,
} from "../api/client";
import { useAppState } from "../state/AppStateContext";

interface ApiTokenRecord {
  token_id: string;
  user_id: string;
  tenant_slug: string;
  label: string;
  roles: string[];
  allowed_companies?: string[];
  allowed_plants?: string[];
  is_agent: boolean;
  expires_at?: string | null;
  revoked: boolean;
  created_at: string;
}

interface MintTokenResponse {
  token?: string;
  raw_token?: string;
  record: ApiTokenRecord;
}

const ASSIGNABLE_ROLES: Array<{ value: string; label: string }> = [
  { value: "admin", label: "Admin" },
  { value: "accountant", label: "Accountant" },
  { value: "engineer", label: "Engineer" },
  { value: "planner", label: "Planner" },
  { value: "buyer", label: "Buyer" },
  { value: "sales_rep", label: "Sales Rep" },
  { value: "warehouse_operator", label: "Warehouse" },
  { value: "shop_floor_operator", label: "Shop Floor" },
  { value: "quality_inspector", label: "Quality" },
  { value: "auditor", label: "Auditor (Read-Only)" },
];

type AuthTabMode = "login" | "register" | "token" | "tokens";

export function AuthModal() {
  const queryClient = useQueryClient();
  const {
    authModalOpen,
    setAuthModalOpen,
    authUser,
    setAuthUser,
    isLiveServerConnected,
    liveAuthenticated,
    setBackendLive,
    setNeedsSetup,
    tenants,
    setTenants,
    activeTenant,
    setActiveTenant,
    pushToast,
    reportApiError,
  } = useAppState();

  const [mode, setMode] = useState<AuthTabMode>("login");
  const [email, setEmail] = useState("");
  const [displayName, setDisplayName] = useState("");
  const [password, setPassword] = useState("");
  const [bearerToken, setBearerToken] = useState(() => getStoredBearerToken() ?? "");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  // API & Agent Token Management state
  const [tokenLabel, setTokenLabel] = useState("");
  const [tokenKind, setTokenKind] = useState<"personal" | "agent">("personal");
  const [selectedRoles, setSelectedRoles] = useState<string[]>(["admin"]);
  const [expiresInDays, setExpiresInDays] = useState<string>("90");
  const [minting, setMinting] = useState(false);
  const [revokingId, setRevokingId] = useState<string | null>(null);
  const [newlyMintedSecret, setNewlyMintedSecret] = useState<{
    rawToken: string;
    label: string;
    isAgent: boolean;
  } | null>(null);
  const [copiedSecret, setCopiedSecret] = useState(false);

  useEffect(() => {
    if (!authModalOpen) return;
    setError(null);
    setNewlyMintedSecret(null);
    if (liveAuthenticated) {
      setMode("tokens");
    } else {
      setMode((prev) => (prev === "tokens" ? "login" : prev));
    }
  }, [authModalOpen, liveAuthenticated]);

  const tokensQueryEnabled = authModalOpen && liveAuthenticated && mode === "tokens";

  const tokensQuery = useQuery({
    queryKey: ["auth-tokens", activeTenant],
    queryFn: () =>
      apiRequest<{ tokens: ApiTokenRecord[] }>("/auth/tokens", {
        query: activeTenant ? { tenant: activeTenant } : undefined,
      }),
    enabled: tokensQueryEnabled,
    retry: false,
  });

  if (!authModalOpen) return null;

  const hydrateAfterAuth = async () => {
    const [me, tenantRes] = await Promise.all([bomcadApi.authMe(), bomcadApi.listTenants()]);
    const meEmail = me.email || me.user?.email || "";
    const meName = me.display_name || me.user?.display_name || meEmail || "Owner";
    setAuthUser({ email: meEmail, display_name: meName });
    setNeedsSetup(false);
    setBackendLive(true);
    if (Array.isArray(tenantRes.tenants) && tenantRes.tenants.length > 0) {
      setTenants(tenantRes.tenants);
      if (!tenantRes.tenants.some((t) => t.slug === activeTenant)) {
        setActiveTenant(tenantRes.tenants[0].slug);
      }
    } else {
      setTenants([]);
      setActiveTenant("");
    }
    void queryClient.invalidateQueries();
  };

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    setBusy(true);
    setError(null);
    try {
      if (mode === "token") {
        setStoredBearerToken(bearerToken.trim() || null);
        await hydrateAfterAuth();
        pushToast({ tone: "ok", title: "Connected with scoped Bomcad token" });
        setAuthModalOpen(false);
        return;
      }
      if (mode === "register") {
        await bomcadApi.register(email.trim(), displayName.trim() || email.split("@")[0], password);
      }
      await bomcadApi.login(email.trim(), password);
      await hydrateAfterAuth();
      pushToast({ tone: "ok", title: "Signed in" });
      setAuthModalOpen(false);
    } catch (err) {
      const formatted = formatApiError(err);
      setError(`${formatted.title}: ${formatted.message}`);
    } finally {
      setBusy(false);
    }
  };

  const handleLogout = async () => {
    try {
      await bomcadApi.logout();
    } catch {
      // ignore
    }
    setStoredBearerToken(null);
    setAuthUser(null);
    if (isLiveServerConnected) {
      setTenants([]);
      setActiveTenant("");
    }
    setNewlyMintedSecret(null);
    void queryClient.invalidateQueries();
    pushToast({ tone: "info", title: "Signed out" });
    setAuthModalOpen(false);
  };

  const toggleRole = (roleValue: string) => {
    setSelectedRoles((prev) => {
      if (prev.includes(roleValue)) {
        return prev.length > 1 ? prev.filter((r) => r !== roleValue) : prev;
      }
      return [...prev, roleValue];
    });
  };

  const handleMintToken = async (e: React.FormEvent) => {
    e.preventDefault();
    const cleanLabel = tokenLabel.trim();
    if (!cleanLabel) {
      setError("Enter a descriptive label for the token.");
      return;
    }
    if (tokenKind === "personal" && selectedRoles.length === 0) {
      setError("Select at least one role for a personal API token.");
      return;
    }

    setMinting(true);
    setError(null);
    try {
      const parsedDays = expiresInDays ? Number(expiresInDays) : undefined;
      const payload: Record<string, unknown> = {
        tenant_slug: activeTenant,
        label: cleanLabel,
        is_agent: tokenKind === "agent",
        roles: tokenKind === "agent" ? [] : selectedRoles,
      };
      if (parsedDays && Number.isFinite(parsedDays) && parsedDays >= 1 && parsedDays <= 365) {
        payload.expires_in_days = Math.floor(parsedDays);
      }

      const res = await apiRequest<MintTokenResponse>("/auth/tokens", {
        method: "POST",
        body: payload,
      });
      const rawToken = res.raw_token || res.token || "";
      setNewlyMintedSecret({
        rawToken,
        label: cleanLabel,
        isAgent: tokenKind === "agent",
      });
      setTokenLabel("");
      void queryClient.invalidateQueries({ queryKey: ["auth-tokens", activeTenant] });
      pushToast({
        tone: "ok",
        title: `Minted ${tokenKind === "agent" ? "agent" : "API"} token "${cleanLabel}"`,
        detail: `Scoped to tenant ${activeTenant}. Copy the secret now.`,
      });
    } catch (err) {
      const formatted = formatApiError(err);
      setError(`${formatted.title}: ${formatted.message}`);
      reportApiError("Mint API token", err);
    } finally {
      setMinting(false);
    }
  };

  const handleRevokeToken = async (token: ApiTokenRecord) => {
    setRevokingId(token.token_id);
    setError(null);
    try {
      await apiRequest<{ token_id: string; revoked: boolean }>(
        `/auth/tokens/${encodeURIComponent(token.token_id)}`,
        { method: "DELETE" },
      );
      void queryClient.invalidateQueries({ queryKey: ["auth-tokens", activeTenant] });
      pushToast({
        tone: "info",
        title: `Revoked token "${token.label}"`,
        detail: `Token ${token.token_id} can no longer authenticate.`,
      });
    } catch (err) {
      const formatted = formatApiError(err);
      setError(`${formatted.title}: ${formatted.message}`);
      reportApiError("Revoke API token", err);
    } finally {
      setRevokingId(null);
    }
  };

  const handleCopySecret = async () => {
    if (!newlyMintedSecret?.rawToken) return;
    try {
      await navigator.clipboard.writeText(newlyMintedSecret.rawToken);
      setCopiedSecret(true);
      window.setTimeout(() => setCopiedSecret(false), 1800);
    } catch {
      // Clipboard unavailable in restricted contexts.
    }
  };

  const tokenList = Array.isArray(tokensQuery.data?.tokens) ? tokensQuery.data.tokens : [];
  const activeTenantLabel =
    tenants.find((t) => t.slug === activeTenant)?.legal_name || activeTenant;

  return (
    <div
      className="modal-backdrop"
      role="dialog"
      aria-modal="true"
      aria-label="Bomcad Authentication"
      onClick={() => setAuthModalOpen(false)}
    >
      <div
        className="modal-card"
        style={{ maxWidth: mode === "tokens" ? 620 : 460 }}
        onClick={(e) => e.stopPropagation()}
      >
        <div className="modal-header">
          <div style={{ display: "inline-flex", alignItems: "center", gap: 8, fontWeight: 650 }}>
            <ShieldCheck size={16} style={{ color: "var(--accent)", flexShrink: 0 }} />
            <span>Account & Access</span>
          </div>
          <button
            type="button"
            className="btn btn-icon btn-ghost"
            onClick={() => setAuthModalOpen(false)}
            aria-label="Close"
          >
            <X size={15} />
          </button>
        </div>

        <div className="modal-body">
          {authUser ? (
            <div className="banner banner-ok" style={{ justifyContent: "space-between" }}>
              <div>
                <div style={{ fontWeight: 650 }}>{authUser.display_name}</div>
                <div className="mono" style={{ fontSize: "var(--text-xs)" }}>
                  {authUser.email}
                </div>
              </div>
              <button type="button" className="btn" onClick={handleLogout}>
                <LogOut size={13} />
                <span>Sign Out</span>
              </button>
            </div>
          ) : null}

          <div className="segmented" style={{ alignSelf: "flex-start", flexWrap: "wrap" }}>
            {liveAuthenticated && (
              <button
                type="button"
                className={mode === "tokens" ? "active" : ""}
                onClick={() => {
                  setError(null);
                  setMode("tokens");
                }}
              >
                <KeyRound size={11} />
                <span>API & Agent Tokens</span>
              </button>
            )}
            <button
              type="button"
              className={mode === "login" ? "active" : ""}
              onClick={() => {
                setError(null);
                setMode("login");
              }}
            >
              Sign In
            </button>
            <button
              type="button"
              className={mode === "register" ? "active" : ""}
              onClick={() => {
                setError(null);
                setMode("register");
              }}
            >
              Register
            </button>
            <button
              type="button"
              className={mode === "token" ? "active" : ""}
              onClick={() => {
                setError(null);
                setMode("token");
              }}
            >
              <KeyRound size={11} />
              <span>Bearer Token</span>
            </button>
          </div>

          {error && <div className="banner banner-error">{error}</div>}

          {mode === "tokens" && liveAuthenticated ? (
            <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
              {newlyMintedSecret && (
                <div
                  className="banner banner-ok"
                  data-testid="minted-token-secret"
                  style={{ flexDirection: "column", alignItems: "stretch", gap: 6 }}
                >
                  <div style={{ fontWeight: 650, fontSize: "var(--text-xs)" }}>
                    New {newlyMintedSecret.isAgent ? "Agent" : "Personal API"} Token Minted (
                    {newlyMintedSecret.label}) — Copy now, shown only once:
                  </div>
                  <div className="deeplink-box">
                    <code style={{ userSelect: "all" }}>{newlyMintedSecret.rawToken}</code>
                    <button
                      type="button"
                      className="btn btn-icon btn-ghost"
                      onClick={handleCopySecret}
                      aria-label="Copy minted token"
                      title="Copy token secret"
                      style={{ width: 22, height: 22, flexShrink: 0 }}
                    >
                      {copiedSecret ? <Check size={12} /> : <Copy size={12} />}
                    </button>
                  </div>
                </div>
              )}

              <form
                onSubmit={handleMintToken}
                style={{
                  display: "flex",
                  flexDirection: "column",
                  gap: 10,
                  padding: 10,
                  borderRadius: "var(--radius-md)",
                  border: "1px solid var(--border-hairline)",
                  background: "var(--bg-panel)",
                }}
              >
                <div
                  style={{
                    display: "flex",
                    alignItems: "center",
                    justifyContent: "space-between",
                    gap: 8,
                    fontSize: "var(--text-xs)",
                    fontWeight: 650,
                    color: "var(--text-secondary)",
                  }}
                >
                  <span>Mint Scoped Token for {activeTenantLabel}</span>
                  <span className="mono">{activeTenant}</span>
                </div>

                <div className="form-grid">
                  <div className="field">
                    <label htmlFor="new-token-label">Token Label</label>
                    <input
                      id="new-token-label"
                      className="input"
                      value={tokenLabel}
                      onChange={(e) => setTokenLabel(e.target.value)}
                      placeholder={
                        tokenKind === "agent"
                          ? "e.g. Shortage Planner Agent"
                          : "e.g. CPA Read-Only Export"
                      }
                      required
                    />
                  </div>
                  <div className="field">
                    <label htmlFor="new-token-expiry">Expiration</label>
                    <select
                      id="new-token-expiry"
                      className="select"
                      value={expiresInDays}
                      onChange={(e) => setExpiresInDays(e.target.value)}
                    >
                      <option value="30">30 days</option>
                      <option value="90">90 days</option>
                      <option value="365">365 days</option>
                      <option value="">No expiration</option>
                    </select>
                  </div>
                </div>

                <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
                  <div className="segmented" role="group" aria-label="Token type">
                    <button
                      type="button"
                      className={tokenKind === "personal" ? "active" : ""}
                      onClick={() => setTokenKind("personal")}
                    >
                      Personal API (bct_)
                    </button>
                    <button
                      type="button"
                      className={tokenKind === "agent" ? "active" : ""}
                      onClick={() => setTokenKind("agent")}
                    >
                      Agent Proposal-Only (bca_)
                    </button>
                  </div>
                  <span style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                    {tokenKind === "agent"
                      ? "Draft-only access (read & propose; human approval required)"
                      : "Scoped human or integration token with explicit permissions."}
                  </span>
                </div>

                {tokenKind === "personal" && (
                  <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
                    {ASSIGNABLE_ROLES.map((role) => {
                      const active = selectedRoles.includes(role.value);
                      return (
                        <button
                          key={role.value}
                          type="button"
                          onClick={() => toggleRole(role.value)}
                          className={`badge ${active ? "badge-teal" : "badge-neutral"}`}
                          style={{ cursor: "pointer" }}
                        >
                          {role.label}
                        </button>
                      );
                    })}
                  </div>
                )}

                <div style={{ display: "flex", justifyContent: "flex-end" }}>
                  <button type="submit" className="btn btn-primary" disabled={minting}>
                    <Plus size={13} />
                    <span>{minting ? "Minting…" : "Mint Token"}</span>
                  </button>
                </div>
              </form>

              <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                <div
                  style={{
                    fontSize: "var(--text-xs)",
                    fontWeight: 650,
                    color: "var(--text-muted)",
                    textTransform: "uppercase",
                    letterSpacing: "0.04em",
                  }}
                >
                  Active & Revoked Tokens ({tokenList.length})
                </div>

                {tokensQuery.isLoading ? (
                  <div style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                    Loading tokens for {activeTenant}…
                  </div>
                ) : tokensQuery.isError ? (
                  <div className="banner banner-error">
                    {formatApiError(tokensQuery.error).title}:{" "}
                    {formatApiError(tokensQuery.error).message}
                  </div>
                ) : tokenList.length === 0 ? (
                  <div style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                    No personal or agent tokens minted yet for {activeTenant}.
                  </div>
                ) : (
                  <div
                    style={{
                      display: "flex",
                      flexDirection: "column",
                      gap: 6,
                      maxHeight: 200,
                      overflowY: "auto",
                    }}
                  >
                    {tokenList.map((tok) => (
                      <div
                        key={tok.token_id}
                        data-testid={`auth-token-row-${tok.token_id}`}
                        style={{
                          display: "flex",
                          alignItems: "center",
                          justifyContent: "space-between",
                          gap: 8,
                          padding: "7px 10px",
                          borderRadius: "var(--radius-sm)",
                          border: "1px solid var(--border-hairline)",
                          background: "var(--bg-card)",
                          opacity: tok.revoked ? 0.6 : 1,
                        }}
                      >
                        <div style={{ minWidth: 0 }}>
                          <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                            <strong style={{ fontSize: "var(--text-sm)" }}>{tok.label}</strong>
                            <span
                              className={`badge ${tok.is_agent ? "badge-orange" : "badge-teal"}`}
                            >
                              {tok.is_agent ? "Agent (bca_)" : "API (bct_)"}
                            </span>
                            {tok.revoked ? (
                              <span className="badge badge-red">Revoked</span>
                            ) : (
                              <span className="badge badge-green">Active</span>
                            )}
                          </div>
                          <div
                            className="mono"
                            style={{
                              fontSize: "var(--text-xs)",
                              color: "var(--text-muted)",
                              marginTop: 2,
                            }}
                          >
                            {tok.token_id} · roles: {tok.roles.join(", ") || "agent"}
                            {tok.expires_at ? ` · exp ${tok.expires_at.slice(0, 10)}` : ""}
                          </div>
                        </div>
                        {!tok.revoked && (
                          <button
                            type="button"
                            className="btn"
                            disabled={revokingId === tok.token_id}
                            onClick={() => void handleRevokeToken(tok)}
                            aria-label={`Revoke token ${tok.label}`}
                          >
                            <Trash2 size={12} />
                            <span>{revokingId === tok.token_id ? "Revoking…" : "Revoke"}</span>
                          </button>
                        )}
                      </div>
                    ))}
                  </div>
                )}
              </div>
            </div>
          ) : (
            <form
              id="auth-form"
              onSubmit={handleSubmit}
              style={{ display: "flex", flexDirection: "column", gap: 10 }}
            >
              {mode === "token" ? (
                <div className="field">
                  <label htmlFor="auth-bearer">Scoped Bomcad Token (bct_... or bca_...)</label>
                  <input
                    id="auth-bearer"
                    type="password"
                    className="input mono"
                    value={bearerToken}
                    onChange={(e) => setBearerToken(e.target.value)}
                    placeholder="bct_..."
                    required
                  />
                </div>
              ) : (
                <>
                  {mode === "register" && (
                    <div className="field">
                      <label htmlFor="auth-name">Display Name</label>
                      <input
                        id="auth-name"
                        className="input"
                        value={displayName}
                        onChange={(e) => setDisplayName(e.target.value)}
                        placeholder="Your Name"
                        required
                      />
                    </div>
                  )}
                  <div className="field">
                    <label htmlFor="auth-email">Email</label>
                    <input
                      id="auth-email"
                      type="email"
                      className="input"
                      value={email}
                      onChange={(e) => setEmail(e.target.value)}
                      placeholder="owner@company.com"
                      required
                    />
                  </div>
                  <div className="field">
                    <label htmlFor="auth-password">Password</label>
                    <input
                      id="auth-password"
                      type="password"
                      className="input"
                      value={password}
                      onChange={(e) => setPassword(e.target.value)}
                      required
                    />
                  </div>
                </>
              )}
            </form>
          )}
        </div>

        <div className="modal-footer">
          <button type="button" className="btn" onClick={() => setAuthModalOpen(false)}>
            Close
          </button>
          {mode !== "tokens" && (
            <button type="submit" form="auth-form" className="btn btn-primary" disabled={busy}>
              {busy ? "Authenticating…" : mode === "register" ? "Create Account" : "Connect"}
            </button>
          )}
        </div>
      </div>
    </div>
  );
}
