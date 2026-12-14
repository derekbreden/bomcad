import React, { useEffect, useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  Camera,
  Check,
  Copy,
  KeyRound,
  Plus,
  ShieldCheck,
  Terminal,
  Trash2,
  X,
} from "lucide-react";
import { apiRequest, formatApiError } from "../api/client";
import { useAppState } from "../state/AppStateContext";

interface AgentTokenRecord {
  token_id: string;
  user_id: string;
  tenant_slug: string;
  label: string;
  roles: string[];
  is_agent: boolean;
  expires_at?: string | null;
  revoked: boolean;
  created_at: string;
}

interface MintAgentTokenResponse {
  token?: string;
  raw_token?: string;
  record: AgentTokenRecord;
}

type HarnessId = "claude" | "codex" | "antigravity" | "opencode";

const HARNESS_TABS: Array<{ id: HarnessId; label: string; defaultTokenLabel: string }> = [
  { id: "claude", label: "Claude Code", defaultTokenLabel: "Claude Code" },
  { id: "codex", label: "Codex", defaultTokenLabel: "Codex" },
  { id: "antigravity", label: "Antigravity", defaultTokenLabel: "Antigravity" },
  { id: "opencode", label: "OpenCode", defaultTokenLabel: "OpenCode" },
];

function buildSnippet(
  harness: HarnessId,
  origin: string,
  tenant: string,
  token: string,
): string {
  const apiUrl = `${origin.replace(/\/+$/, "")}/api`;
  switch (harness) {
    case "claude":
      return [
        "claude mcp add bomcad \\",
        `  -e BOMCAD_API_URL="${apiUrl}" \\`,
        `  -e BOMCAD_TENANT="${tenant}" \\`,
        `  -e BOMCAD_TOKEN="${token}" \\`,
        "  -- bomcad mcp",
      ].join("\n");
    case "codex":
      return [
        "codex mcp add bomcad \\",
        `  --env BOMCAD_API_URL="${apiUrl}" \\`,
        `  --env BOMCAD_TENANT="${tenant}" \\`,
        `  --env BOMCAD_TOKEN="${token}" \\`,
        "  -- bomcad mcp",
      ].join("\n");
    case "antigravity":
      return [
        "agy mcp add bomcad \\",
        `  --env BOMCAD_API_URL="${apiUrl}" \\`,
        `  --env BOMCAD_TENANT="${tenant}" \\`,
        `  --env BOMCAD_TOKEN="${token}" \\`,
        "  -- bomcad mcp",
      ].join("\n");
    case "opencode":
      return [
        "opencode mcp add bomcad --global \\",
        `  --env BOMCAD_API_URL="${apiUrl}" \\`,
        `  --env BOMCAD_TENANT="${tenant}" \\`,
        `  --env BOMCAD_TOKEN="${token}" \\`,
        "  -- bomcad mcp",
      ].join("\n");
  }
}

export function AgentConnectModal() {
  const queryClient = useQueryClient();
  const {
    agentConnectOpen,
    setAgentConnectOpen,
    activeTenant,
    activeTenantObj,
    liveAuthenticated,
    pushToast,
    reportApiError,
  } = useAppState();

  const [harness, setHarness] = useState<HarnessId>("claude");
  const [label, setLabel] = useState("Claude Code");
  const [expiresInDays, setExpiresInDays] = useState("90");
  const [minting, setMinting] = useState(false);
  const [revokingId, setRevokingId] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [mintedToken, setMintedToken] = useState<{ rawToken: string; label: string } | null>(null);
  const [copiedTarget, setCopiedTarget] = useState<"snippet" | "token" | null>(null);

  useEffect(() => {
    if (!agentConnectOpen) return;
    setError(null);
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        setAgentConnectOpen(false);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [agentConnectOpen, setAgentConnectOpen]);

  const tokensQuery = useQuery({
    queryKey: ["auth-tokens", activeTenant],
    queryFn: () =>
      apiRequest<{ tokens: AgentTokenRecord[] }>(
        `/tenants/${encodeURIComponent(activeTenant)}/tokens`,
      ),
    enabled: agentConnectOpen && liveAuthenticated && Boolean(activeTenant),
    retry: false,
  });

  const activeAgentTokens = useMemo(() => {
    const all = Array.isArray(tokensQuery.data?.tokens) ? tokensQuery.data.tokens : [];
    return all.filter((t) => t.is_agent && !t.revoked);
  }, [tokensQuery.data]);

  const origin =
    typeof window !== "undefined" &&
    window.location.origin &&
    window.location.origin !== "null"
      ? window.location.origin
      : "http://127.0.0.1:3480";
  const tenantSlug = activeTenant || "your-company";
  const companyDisplay = activeTenantObj?.legal_name || tenantSlug;
  const displayToken = mintedToken?.rawToken || "<CREATE_AGENT_TOKEN_ABOVE>";
  const activeSnippet = buildSnippet(harness, origin, tenantSlug, displayToken);

  if (!agentConnectOpen) return null;

  const copyText = async (text: string, target: "snippet" | "token") => {
    try {
      await navigator.clipboard.writeText(text);
      setCopiedTarget(target);
      window.setTimeout(() => setCopiedTarget(null), 1800);
    } catch {
      // Clipboard unavailable in restricted browser contexts.
    }
  };

  const handleSelectHarness = (next: HarnessId) => {
    setHarness(next);
    const meta = HARNESS_TABS.find((h) => h.id === next);
    if (
      meta &&
      (label.trim() === "" ||
        HARNESS_TABS.some((h) => h.defaultTokenLabel.toLowerCase() === label.trim().toLowerCase()))
    ) {
      setLabel(meta.defaultTokenLabel);
    }
  };

  const handleMintAgentToken = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!liveAuthenticated) {
      setError("Sign in and open a company workspace first to create a live draft-only token.");
      return;
    }
    const cleanLabel = label.trim();
    if (!cleanLabel) {
      setError("Enter a short name for this agent connection (for example, Claude Code).");
      return;
    }

    setMinting(true);
    setError(null);
    try {
      const parsedDays = expiresInDays ? Number(expiresInDays) : undefined;
      const payload: Record<string, unknown> = {
        tenant_slug: activeTenant,
        label: cleanLabel,
        is_agent: true,
        roles: [],
      };
      if (parsedDays && Number.isFinite(parsedDays) && parsedDays >= 1 && parsedDays <= 365) {
        payload.expires_in_days = Math.floor(parsedDays);
      }

      const res = await apiRequest<MintAgentTokenResponse>(
        `/tenants/${encodeURIComponent(activeTenant)}/tokens`,
        {
          method: "POST",
          body: payload,
        },
      );
      const rawToken = res.raw_token || res.token || "";
      setMintedToken({ rawToken, label: cleanLabel });
      void queryClient.invalidateQueries({ queryKey: ["auth-tokens", activeTenant] });
      pushToast({
        tone: "ok",
        title: `Created agent token "${cleanLabel}"`,
        detail: "Draft-only token ready. Copy the command below into your agent app.",
      });
    } catch (err) {
      const formatted = formatApiError(err);
      setError(formatted.message || "Could not create agent token.");
      reportApiError("Create agent token", err);
    } finally {
      setMinting(false);
    }
  };

  const handleRevoke = async (tok: AgentTokenRecord) => {
    setRevokingId(tok.token_id);
    setError(null);
    try {
      await apiRequest<{ deleted?: boolean; token_id?: string; revoked?: boolean }>(
        `/tenants/${encodeURIComponent(activeTenant)}/tokens/${encodeURIComponent(tok.token_id)}`,
        { method: "DELETE" },
      );
      void queryClient.invalidateQueries({ queryKey: ["auth-tokens", activeTenant] });
      pushToast({
        tone: "info",
        title: `Revoked "${tok.label}"`,
        detail: "This agent token can no longer access your workspace.",
      });
    } catch (err) {
      const formatted = formatApiError(err);
      setError(formatted.message || "Could not revoke agent token.");
      reportApiError("Revoke agent token", err);
    } finally {
      setRevokingId(null);
    }
  };

  return (
    <div
      className="modal-backdrop"
      role="dialog"
      aria-modal="true"
      aria-label="Connect Your AI Agent"
      data-testid="agent-connect-modal"
      onClick={() => setAgentConnectOpen(false)}
    >
      <div
        className="modal-card"
        style={{ maxWidth: 680 }}
        onClick={(e) => e.stopPropagation()}
      >
        <div className="modal-header">
          <div style={{ display: "inline-flex", alignItems: "center", gap: 8, fontWeight: 650 }}>
            <Terminal size={16} style={{ color: "var(--accent)", flexShrink: 0 }} />
            <span>Connect Your AI Agent</span>
          </div>
          <button
            type="button"
            className="btn btn-icon btn-ghost"
            onClick={() => setAgentConnectOpen(false)}
            aria-label="Close"
          >
            <X size={15} />
          </button>
        </div>

        <div className="modal-body" style={{ gap: 14 }}>
          <p style={{ margin: 0, fontSize: "var(--text-sm)", color: "var(--text-secondary)" }}>
            Use Bomcad alongside your own AI harness — Claude Code, Codex, Antigravity, or OpenCode — with zero built-in chat boxes or LLM API keys.
          </p>

          {/* Option 1 — Screenshot + Inspector (Zero Setup) */}
          <section
            aria-label="Option 1: Screenshot and Inspector"
            style={{
              padding: "10px 12px",
              borderRadius: "var(--radius-md)",
              border: "1px solid var(--border-hairline)",
              background: "var(--bg-panel)",
              display: "flex",
              alignItems: "flex-start",
              gap: 10,
            }}
          >
            <Camera size={16} style={{ color: "var(--accent)", flexShrink: 0, marginTop: 2 }} />
            <div style={{ minWidth: 0 }}>
              <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
                <strong style={{ fontSize: "var(--text-sm)" }}>
                  Option 1 — Screenshot + Inspector
                </strong>
                <span className="badge badge-neutral">Zero setup</span>
              </div>
              <p
                style={{
                  margin: "3px 0 0",
                  fontSize: "var(--text-xs)",
                  color: "var(--text-secondary)",
                }}
              >
                Click any 3D part, face, invoice, or order so its exact IDs, coordinates, and balances appear in the right-hand Properties Inspector, then drop a screenshot straight into your agent chat.
              </p>
            </div>
          </section>

          {/* Option 2 — Live MCP Tools + Human-Gated Approvals */}
          <section
            aria-label="Option 2: Live MCP Tools and Human-Gated Approvals"
            style={{
              padding: "12px",
              borderRadius: "var(--radius-md)",
              border: "1px solid var(--border-hairline)",
              background: "var(--bg-card)",
              display: "flex",
              flexDirection: "column",
              gap: 12,
            }}
          >
            <div
              style={{
                display: "flex",
                alignItems: "center",
                justifyContent: "space-between",
                gap: 8,
                flexWrap: "wrap",
              }}
            >
              <strong style={{ fontSize: "var(--text-sm)" }}>
                Option 2 — Live MCP Tools + Human-Gated Approvals
              </strong>
              <span className="badge badge-teal">{companyDisplay}</span>
            </div>

            <div className="banner banner-info" style={{ padding: "8px 10px" }}>
              <ShieldCheck size={15} style={{ color: "var(--accent)", flexShrink: 0, marginTop: 1 }} />
              <span style={{ fontSize: "var(--text-xs)" }}>
                Agents get a draft-only token (<code className="mono">bca_</code>). They can inspect live data and stage drafts in Approvals, and can never post money or modify closed periods without your click.
              </span>
            </div>

            {error && (
              <div className="banner banner-error" role="alert">
                {error}
              </div>
            )}

            {/* Create Agent Token Form */}
            <form
              onSubmit={handleMintAgentToken}
              style={{
                display: "flex",
                flexDirection: "column",
                gap: 8,
                padding: "10px",
                borderRadius: "var(--radius-sm)",
                border: "1px solid var(--border-hairline)",
                background: "var(--bg-panel)",
              }}
            >
              <div className="form-grid">
                <div className="field">
                  <label htmlFor="agent-token-label">Agent Name</label>
                  <input
                    id="agent-token-label"
                    className="input"
                    value={label}
                    onChange={(e) => setLabel(e.target.value)}
                    placeholder="e.g. Claude Code"
                    required
                  />
                </div>
                <div className="field">
                  <label htmlFor="agent-token-expiry">Expiration</label>
                  <select
                    id="agent-token-expiry"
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
              <div
                style={{
                  display: "flex",
                  alignItems: "center",
                  justifyContent: "space-between",
                  gap: 8,
                  flexWrap: "wrap",
                }}
              >
                <span style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                  {liveAuthenticated
                    ? `Scoped exclusively to ${companyDisplay}.`
                    : "Preview mode — sign in to a local workspace to mint a live token."}
                </span>
                <button
                  type="submit"
                  className="btn btn-primary"
                  data-testid="create-agent-token-btn"
                  disabled={minting || !liveAuthenticated}
                >
                  <Plus size={13} />
                  <span>{minting ? "Creating…" : "Create Agent Token"}</span>
                </button>
              </div>
            </form>

            {mintedToken && (
              <div
                className="banner banner-ok"
                data-testid="agent-minted-secret"
                style={{ flexDirection: "column", alignItems: "stretch", gap: 6 }}
              >
                <div style={{ fontSize: "var(--text-xs)", fontWeight: 650 }}>
                  Draft-only token created for {mintedToken.label} (shown once — already filled into the commands below):
                </div>
                <div className="deeplink-box">
                  <code style={{ userSelect: "all" }}>{mintedToken.rawToken}</code>
                  <button
                    type="button"
                    className="btn btn-icon btn-ghost"
                    onClick={() => void copyText(mintedToken.rawToken, "token")}
                    aria-label="Copy agent token"
                    title="Copy token"
                    style={{ width: 22, height: 22, flexShrink: 0 }}
                  >
                    {copiedTarget === "token" ? <Check size={12} /> : <Copy size={12} />}
                  </button>
                </div>
              </div>
            )}

            {/* Ready-to-copy MCP Setup Snippets */}
            <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
              <div
                style={{
                  display: "flex",
                  alignItems: "center",
                  justifyContent: "space-between",
                  gap: 8,
                  flexWrap: "wrap",
                }}
              >
                <div className="segmented" role="tablist" aria-label="Agent harness">
                  {HARNESS_TABS.map((tab) => (
                    <button
                      key={tab.id}
                      type="button"
                      role="tab"
                      aria-selected={harness === tab.id}
                      className={harness === tab.id ? "active" : ""}
                      onClick={() => handleSelectHarness(tab.id)}
                    >
                      {tab.label}
                    </button>
                  ))}
                </div>
                <button
                  type="button"
                  className="btn"
                  data-testid="copy-mcp-snippet-btn"
                  onClick={() => void copyText(activeSnippet, "snippet")}
                >
                  {copiedTarget === "snippet" ? <Check size={13} /> : <Copy size={13} />}
                  <span>{copiedTarget === "snippet" ? "Copied" : "Copy Command"}</span>
                </button>
              </div>

              <pre className="code-block" data-testid="agent-mcp-snippet">
                <code>{activeSnippet}</code>
              </pre>
            </div>

            {/* Active Agent Tokens List */}
            {liveAuthenticated && (
              <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                <div
                  style={{
                    fontSize: "var(--text-xs)",
                    fontWeight: 650,
                    color: "var(--text-muted)",
                    textTransform: "uppercase",
                    letterSpacing: "0.04em",
                    display: "inline-flex",
                    alignItems: "center",
                    gap: 5,
                  }}
                >
                  <KeyRound size={11} style={{ flexShrink: 0 }} />
                  <span>Active Agent Tokens ({activeAgentTokens.length})</span>
                </div>

                {tokensQuery.isLoading ? (
                  <div style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                    Loading active agent tokens…
                  </div>
                ) : activeAgentTokens.length === 0 ? (
                  <div style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                    No active agent tokens for {companyDisplay} yet.
                  </div>
                ) : (
                  <div
                    style={{
                      display: "flex",
                      flexDirection: "column",
                      gap: 6,
                      maxHeight: 150,
                      overflowY: "auto",
                    }}
                  >
                    {activeAgentTokens.map((tok) => (
                      <div
                        key={tok.token_id}
                        style={{
                          display: "flex",
                          alignItems: "center",
                          justifyContent: "space-between",
                          gap: 8,
                          padding: "7px 10px",
                          borderRadius: "var(--radius-sm)",
                          border: "1px solid var(--border-hairline)",
                          background: "var(--bg-panel)",
                        }}
                      >
                        <div style={{ minWidth: 0 }}>
                          <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                            <strong style={{ fontSize: "var(--text-sm)" }}>{tok.label}</strong>
                            <span className="badge badge-orange">Draft-only</span>
                          </div>
                          <div
                            className="mono"
                            style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}
                          >
                            {tok.token_id}
                            {tok.expires_at ? ` · expires ${tok.expires_at.slice(0, 10)}` : ""}
                          </div>
                        </div>
                        <button
                          type="button"
                          className="btn"
                          disabled={revokingId === tok.token_id}
                          onClick={() => void handleRevoke(tok)}
                          aria-label={`Revoke ${tok.label}`}
                        >
                          <Trash2 size={12} />
                          <span>{revokingId === tok.token_id ? "Revoking…" : "Revoke"}</span>
                        </button>
                      </div>
                    ))}
                  </div>
                )}
              </div>
            )}
          </section>
        </div>

        <div className="modal-footer">
          <button type="button" className="btn" onClick={() => setAgentConnectOpen(false)}>
            Done
          </button>
        </div>
      </div>
    </div>
  );
}
