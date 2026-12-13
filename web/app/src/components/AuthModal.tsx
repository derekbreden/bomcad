import React, { useState } from "react";
import { KeyRound, LogOut, ShieldCheck, X } from "lucide-react";
import { bomcadApi, getStoredBearerToken, setStoredBearerToken } from "../api/client";
import { useAppState } from "../state/AppStateContext";

export function AuthModal() {
  const {
    authModalOpen,
    setAuthModalOpen,
    authUser,
    setAuthUser,
    setBackendLive,
    setTenants,
    setActiveTenant,
    pushToast,
  } = useAppState();

  const [mode, setMode] = useState<"login" | "register" | "token">("login");
  const [email, setEmail] = useState("");
  const [displayName, setDisplayName] = useState("");
  const [password, setPassword] = useState("");
  const [bearerToken, setBearerToken] = useState(() => getStoredBearerToken() ?? "");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  if (!authModalOpen) return null;

  const hydrateAfterAuth = async () => {
    const [me, tenantRes] = await Promise.all([bomcadApi.authMe(), bomcadApi.listTenants()]);
    const meEmail = me.email || me.user?.email || "";
    const meName = me.display_name || me.user?.display_name || meEmail || "Owner";
    setAuthUser({ email: meEmail, display_name: meName });
    setBackendLive(true);
    if (tenantRes.tenants.length > 0) {
      setTenants(tenantRes.tenants);
      setActiveTenant(tenantRes.tenants[0].slug);
    }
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
      pushToast({ tone: "ok", title: "Signed in to Bomcad v2 server" });
      setAuthModalOpen(false);
    } catch (err) {
      setError(err instanceof Error ? err.message : "Authentication failed");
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
    pushToast({ tone: "info", title: "Signed out" });
    setAuthModalOpen(false);
  };

  return (
    <div
      className="modal-backdrop"
      role="dialog"
      aria-modal="true"
      aria-label="Bomcad Authentication"
      onClick={() => setAuthModalOpen(false)}
    >
      <div className="modal-card" style={{ maxWidth: 440 }} onClick={(e) => e.stopPropagation()}>
        <div className="modal-header">
          <div style={{ display: "inline-flex", alignItems: "center", gap: 8, fontWeight: 650 }}>
            <ShieldCheck size={16} style={{ color: "var(--accent)" }} />
            <span>Bomcad v2 Session</span>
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

          <div className="segmented" style={{ alignSelf: "flex-start" }}>
            <button
              type="button"
              className={mode === "login" ? "active" : ""}
              onClick={() => setMode("login")}
            >
              Sign In
            </button>
            <button
              type="button"
              className={mode === "register" ? "active" : ""}
              onClick={() => setMode("register")}
            >
              Register
            </button>
            <button
              type="button"
              className={mode === "token" ? "active" : ""}
              onClick={() => setMode("token")}
            >
              <KeyRound size={11} />
              <span>Bearer Token</span>
            </button>
          </div>

          {error && <div className="banner banner-error">{error}</div>}

          <form id="auth-form" onSubmit={handleSubmit} style={{ display: "flex", flexDirection: "column", gap: 10 }}>
            {mode === "token" ? (
              <div className="field">
                <label htmlFor="auth-bearer">Scoped Bomcad Token (bct_...)</label>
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
                      placeholder="Derek B."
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
        </div>

        <div className="modal-footer">
          <button type="button" className="btn" onClick={() => setAuthModalOpen(false)}>
            Close
          </button>
          <button type="submit" form="auth-form" className="btn btn-primary" disabled={busy}>
            {busy ? "Authenticating…" : mode === "register" ? "Create Account" : "Connect"}
          </button>
        </div>
      </div>
    </div>
  );
}
