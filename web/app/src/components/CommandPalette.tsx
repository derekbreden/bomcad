/**
 * Honest ⌘K Command Palette
 * Searches ONLY real implemented destinations, live tenant records (when connected),
 * and workspace actions. Zero broken or ghost SAP T-codes, zero demo fallbacks when live.
 */

import { useEffect, useMemo, useRef, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { ArrowRight, Plus, Search, SlidersHorizontal, SunMoon, Terminal } from "lucide-react";
import { bomcadApi } from "../api/client";
import { useAppState } from "../state/AppStateContext";
import { DESTINATIONS, type DestinationId } from "../types/domain";
import { DEMO_ENGINEERING_PARTS, DEMO_INVOICES, DEMO_PROPOSALS } from "../data/demoWorkspace";
import { isHanaSandboxTenant } from "../data/hanaSandboxData";
import { getDestinationDisplayLabel, getProfileConfig } from "../lib/profiles";

interface CommandEntry {
  id: string;
  group: string;
  label: string;
  detail: string;
  keywords: string;
  run: () => void;
}

function asStr(val: unknown, fallback = ""): string {
  if (typeof val === "string") return val;
  if (typeof val === "number" || typeof val === "boolean") return String(val);
  return fallback;
}

export function CommandPalette() {
  const {
    commandPaletteOpen,
    setCommandPaletteOpen,
    navigate,
    theme,
    setTheme,
    density,
    setDensity,
    setInspectorOpen,
    setCreateTenantOpen,
    setAgentConnectOpen,
    inspect,
    activeTenant,
    activeTenantProfile,
    isLiveServerConnected,
    liveAuthenticated,
    hanaMeta,
    showAllWorkspaces,
    setShowAllWorkspaces,
  } = useAppState();

  const [query, setQuery] = useState("");
  const [selectedIndex, setSelectedIndex] = useState(0);
  const inputRef = useRef<HTMLInputElement | null>(null);

  const liveSearchEnabled = commandPaletteOpen && liveAuthenticated;

  const liveItemsQuery = useQuery({
    queryKey: ["cmd-items", activeTenant],
    queryFn: () => bomcadApi.listMaster(activeTenant, "items", { limit: 50 }),
    enabled: liveSearchEnabled,
    staleTime: 15_000,
    retry: false,
  });

  const liveInvoicesQuery = useQuery({
    queryKey: ["cmd-invoices", activeTenant],
    queryFn: () => bomcadApi.booksOp(activeTenant, "books.invoices.list", {}),
    enabled: liveSearchEnabled,
    staleTime: 15_000,
    retry: false,
  });

  const liveProposalsQuery = useQuery({
    queryKey: ["cmd-proposals", activeTenant],
    queryFn: () => bomcadApi.listProposals(activeTenant),
    enabled: liveSearchEnabled,
    staleTime: 15_000,
    retry: false,
  });

  const isLoadingLiveRecords =
    liveSearchEnabled &&
    (liveItemsQuery.isFetching || liveInvoicesQuery.isFetching || liveProposalsQuery.isFetching);

  const entries = useMemo<CommandEntry[]>(() => {
    const isOfflineHana = !isLiveServerConnected && isHanaSandboxTenant(activeTenant);
    const profileConfig = getProfileConfig(activeTenantProfile, {
      isLive: isLiveServerConnected,
      hasHanaSandbox: hanaMeta.active,
      isOfflineHanaTenant: isOfflineHana,
      showAllWorkspaces,
    });
    const baseProfileConfig = getProfileConfig(activeTenantProfile, {
      isLive: isLiveServerConnected,
      hasHanaSandbox: hanaMeta.active,
      isOfflineHanaTenant: isOfflineHana,
      showAllWorkspaces: false,
    });

    const allowedRouteSet = new Set<DestinationId>(profileConfig.recommendedRoutes);
    const visibleDestinations = DESTINATIONS.filter((d) => allowedRouteSet.has(d.id));

    // Order destinations matching the profile's default area first.
    const orderedDestinations = [
      ...visibleDestinations.filter((d) => d.area === profileConfig.defaultArea),
      ...visibleDestinations.filter((d) => d.area !== profileConfig.defaultArea),
    ];

    const destEntries: CommandEntry[] = orderedDestinations.map((d) => {
      const displayLabel = getDestinationDisplayLabel(
        d.id,
        d.label,
        activeTenantProfile,
        isLiveServerConnected,
      );
      return {
        id: `dest-${d.id}`,
        group: d.area.toUpperCase(),
        label: displayLabel,
        detail: d.description,
        keywords: `${d.area} ${d.label} ${displayLabel} ${d.route} ${d.description}`.toLowerCase(),
        run: () => {
          navigate(d.id);
          setCommandPaletteOpen(false);
        },
      };
    });

    let itemEntries: CommandEntry[] = [];
    let invoiceEntries: CommandEntry[] = [];
    let proposalEntries: CommandEntry[] = [];

    if (isLiveServerConnected) {
      // Strictly live records — NEVER merge DEMO_* arrays when connected to a live server.
      const rawItems = Array.isArray(liveItemsQuery.data?.items) ? liveItemsQuery.data.items : [];
      const itemDest: DestinationId = profileConfig.primaryDestinationsByArea.engineering.includes(
        "eng.parts",
      )
        ? "eng.parts"
        : "ops.master";
      itemEntries = rawItems.map((entry) => {
        const data = (entry.data ?? {}) as Record<string, unknown>;
        const id = asStr(entry.id || data.id, "ITEM");
        const sku = asStr(data.sku, id);
        const name = asStr(data.name, sku);
        const kind = asStr(data.kind, "item");
        const baseUnit = asStr(data.base_unit, "EA");
        const stdCost = asStr(data.standard_unit_cost_6dp, "—");
        const sellPrice = asStr(data.default_sell_price, "—");
        return {
          id: `live-item-${id}`,
          group: "ITEMS",
          label: `${sku} · ${name}`,
          detail: `${kind} · ${baseUnit} · Cost ${stdCost} · Sell ${sellPrice}`,
          keywords: `${id} ${sku} ${name} ${kind} ${baseUnit} item part master`.toLowerCase(),
          run: () => {
            navigate(itemDest);
            inspect({
              id,
              kind: "Master Item",
              area: itemDest === "eng.parts" ? "engineering" : "operations",
              title: name,
              status: { label: kind, tone: "teal" },
              version: entry.version,
              deepLink: `bomcad://${activeTenant}/operations/master/items/${id}`,
              hanaLineageRef: hanaMeta.active ? { entity: "item", id } : undefined,
              sections: [
                {
                  title: "Item Master",
                  items: [
                    { label: "SKU", value: sku, mono: true },
                    { label: "Kind", value: kind },
                    { label: "Base Unit", value: baseUnit, mono: true },
                    { label: "Standard Cost", value: stdCost, mono: true },
                    { label: "Default Sell Price", value: sellPrice, mono: true },
                  ],
                },
              ],
            });
            setCommandPaletteOpen(false);
          },
        };
      });

      const invPayload = liveInvoicesQuery.data as Record<string, unknown> | undefined;
      const rawInvoices = Array.isArray(invPayload?.invoices)
        ? (invPayload.invoices as Array<Record<string, unknown>>)
        : Array.isArray(invPayload)
          ? (invPayload as Array<Record<string, unknown>>)
          : [];
      invoiceEntries = rawInvoices.map((inv, idx) => {
        const id = asStr(inv.id ?? inv.invoice_id ?? inv.invoice_number, `INV-${idx + 1}`);
        const customer = asStr(inv.customer_name ?? inv.customer_id, "Customer");
        const total = asStr(inv.grand_total ?? inv.total ?? inv.subtotal, "0.00");
        const balance = asStr(inv.balance_due ?? inv.open_balance, total);
        const status = asStr(inv.status, "Open");
        const dueDate = asStr(inv.due_date, "—");
        return {
          id: `live-inv-${id}`,
          group: "BOOKS · INVOICES",
          label: `${id} · ${customer}`,
          detail: `$${total} · ${status}`,
          keywords: `${id} ${customer} ${status} ${total} invoice ar`.toLowerCase(),
          run: () => {
            navigate("books.money-in");
            inspect({
              id,
              kind: "Customer Invoice",
              area: "books",
              title: customer,
              status: {
                label: status,
                tone:
                  status.toLowerCase() === "paid"
                    ? "green"
                    : status.toLowerCase() === "overdue"
                      ? "red"
                      : "teal",
              },
              deepLink: `bomcad://${activeTenant}/books/invoices/${id}`,
              sections: [
                {
                  title: "Amounts & Terms",
                  items: [
                    { label: "Invoice Total", value: `$${total}`, mono: true },
                    { label: "Balance Due", value: `$${balance}`, mono: true },
                    { label: "Due Date", value: dueDate, mono: true },
                  ],
                },
              ],
            });
            setCommandPaletteOpen(false);
          },
        };
      });

      const rawProposals = Array.isArray(liveProposalsQuery.data?.proposals)
        ? liveProposalsQuery.data.proposals
        : [];
      proposalEntries = rawProposals.map((prop, idx) => {
        const id = asStr(prop.id, `PROP-${idx + 1}`);
        const title = asStr(prop.title ?? prop.summary, id);
        const status = asStr(prop.status, "verified");
        const kind = asStr(prop.kind, "proposal");
        const proposedBy = asStr(prop.proposed_by, "system");
        return {
          id: `live-prop-${id}`,
          group: "PENDING REVIEW",
          label: `${id} · ${title}`,
          detail: `${status} · ${kind} · by ${proposedBy}`,
          keywords: `${id} ${title} ${kind} ${status} ${proposedBy} proposal review`.toLowerCase(),
          run: () => {
            navigate("ops.review");
            inspect({
              id,
              kind: "Proposal",
              area: "operations",
              title,
              status: {
                label: status,
                tone:
                  status.toLowerCase() === "executed" || status.toLowerCase() === "approved"
                    ? "green"
                    : status.toLowerCase() === "blocked" || status.toLowerCase() === "rejected"
                      ? "red"
                      : "orange",
              },
              deepLink: `bomcad://${activeTenant}/operations/review/${id}`,
              sections: [
                {
                  title: "Proposal Details",
                  items: [
                    { label: "Kind", value: kind, mono: true },
                    { label: "Status", value: status },
                    { label: "Proposed By", value: proposedBy, mono: true },
                  ],
                },
              ],
            });
            setCommandPaletteOpen(false);
          },
        };
      });
    } else {
      // Offline Studio Preview fallback ONLY when no live backend is connected.
      itemEntries = DEMO_ENGINEERING_PARTS.map((p) => ({
        id: `part-${p.id}`,
        group: "PARTS",
        label: `${p.id} · ${p.name}`,
        detail: `${p.material} · Rev ${p.revision} · Stock ${p.stockOnHand}`,
        keywords: `${p.id} ${p.name} ${p.material} ${p.heatLot}`.toLowerCase(),
        run: () => {
          navigate("eng.parts");
          inspect({
            id: p.id,
            kind: "CAD Part",
            area: "engineering",
            title: `${p.name} (Rev ${p.revision})`,
            status: {
              label: p.fitStatus === "in_range" ? "Fit Verified" : p.fitStatus.toUpperCase(),
              tone: p.fitStatus === "in_range" ? "green" : p.fitStatus === "tight" ? "orange" : "red",
            },
            deepLink: `bomcad://${activeTenant}/engineering/parts/${p.id}`,
            sections: [
              {
                title: "Geometry & Alloy",
                items: [
                  { label: "Material", value: p.material },
                  { label: "Heat / Lot", value: p.heatLot, mono: true },
                  { label: "MRR", value: `${p.mrrPct.toFixed(1)}%` },
                ],
              },
            ],
          });
          setCommandPaletteOpen(false);
        },
      }));

      invoiceEntries = DEMO_INVOICES.map((inv) => ({
        id: `inv-${inv.id}`,
        group: "BOOKS · INVOICES",
        label: `${inv.id} · ${inv.customer}`,
        detail: `$${inv.total} · ${inv.status}`,
        keywords: `${inv.id} ${inv.customer} ${inv.status} invoice`.toLowerCase(),
        run: () => {
          navigate("books.money-in");
          inspect({
            id: inv.id,
            kind: inv.status === "Credit Memo" ? "Credit Memo" : "Customer Invoice",
            area: "books",
            title: inv.customer,
            status: {
              label: inv.status,
              tone: inv.status === "Paid" ? "green" : inv.status === "Overdue" ? "red" : "teal",
            },
            deepLink: `bomcad://${activeTenant}/books/invoices/${inv.id}`,
            sections: [
              {
                title: "Amounts & Terms",
                items: [
                  { label: "Invoice Total", value: `$${inv.total}`, mono: true },
                  { label: "Balance Due", value: `$${inv.balanceDue}`, mono: true },
                  { label: "Due Date", value: inv.dueDate, mono: true },
                ],
              },
            ],
          });
          setCommandPaletteOpen(false);
        },
      }));

      proposalEntries = DEMO_PROPOSALS.map((prop) => ({
        id: `prop-${prop.id}`,
        group: "PENDING REVIEW",
        label: `${prop.id} · ${prop.title}`,
        detail: `${prop.status} · ${prop.impactValue}`,
        keywords: `${prop.id} ${prop.title} ${prop.kind} proposal review`.toLowerCase(),
        run: () => {
          navigate("ops.review");
          setCommandPaletteOpen(false);
        },
      }));
    }

    const actions: CommandEntry[] = [
      {
        id: "act-create-tenant",
        group: "ACTIONS",
        label: "Create New Company",
        detail: "Start a new company workspace with industry starter accounts",
        keywords: "create company tenant new workspace schedule f farm cnc smb",
        run: () => {
          setCommandPaletteOpen(false);
          setCreateTenantOpen(true);
        },
      },
      {
        id: "act-connect-agent",
        group: "ACTIONS",
        label: "Connect AI Agent (MCP)",
        detail: "Create a draft-only agent token and copy MCP commands for Claude Code, Codex, Antigravity, or OpenCode",
        keywords: "connect ai agent mcp claude codex antigravity opencode token approvals",
        run: () => {
          setCommandPaletteOpen(false);
          setAgentConnectOpen(true);
        },
      },
      ...(baseProfileConfig.hiddenByDefaultRoutes.length > 0
        ? [
            {
              id: "act-toggle-workspaces",
              group: "ACTIONS",
              label: showAllWorkspaces ? "Hide Extra Modules" : "More Modules",
              detail: showAllWorkspaces
                ? `Return to modules tailored for ${profileConfig.shortLabel}`
                : "Reveal CAD, CNC, MRP planning, shop floor, and quality modules",
              keywords: "more modules show all workspaces hide extra advanced manufacturing cad cnc",
              run: () => {
                setShowAllWorkspaces(!showAllWorkspaces);
                setCommandPaletteOpen(false);
              },
            },
          ]
        : []),
      {
        id: "act-theme",
        group: "ACTIONS",
        label: `Switch to ${theme === "light" ? "Dark" : "Light"} Theme`,
        detail: "Toggle Bomcad Studio Light / Dark appearance",
        keywords: "theme dark light mode appearance",
        run: () => {
          setTheme(theme === "light" ? "dark" : "light");
          setCommandPaletteOpen(false);
        },
      },
      {
        id: "act-density",
        group: "ACTIONS",
        label: `Switch to ${density === "comfortable" ? "Dense" : "Comfortable"} Density`,
        detail: "Adjust table row cadence and spacing",
        keywords: "density dense comfortable compact",
        run: () => {
          setDensity(density === "comfortable" ? "dense" : "comfortable");
          setCommandPaletteOpen(false);
        },
      },
      {
        id: "act-inspector",
        group: "ACTIONS",
        label: "Toggle Right-Side Properties Inspector (⌥⌘I)",
        detail: "Show or hide structured metadata panel",
        keywords: "inspector properties details panel",
        run: () => {
          setInspectorOpen((v) => !v);
          setCommandPaletteOpen(false);
        },
      },
    ];

    return [...destEntries, ...actions, ...itemEntries, ...invoiceEntries, ...proposalEntries];
  }, [
    activeTenant,
    activeTenantProfile,
    density,
    hanaMeta.active,
    inspect,
    isLiveServerConnected,
    liveInvoicesQuery.data,
    liveItemsQuery.data,
    liveProposalsQuery.data,
    navigate,
    setAgentConnectOpen,
    setCommandPaletteOpen,
    setCreateTenantOpen,
    setDensity,
    setInspectorOpen,
    setShowAllWorkspaces,
    setTheme,
    showAllWorkspaces,
    theme,
  ]);

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return entries.slice(0, 14);
    return entries.filter((e) => e.keywords.includes(q)).slice(0, 18);
  }, [entries, query]);

  useEffect(() => {
    if (commandPaletteOpen) {
      setQuery("");
      setSelectedIndex(0);
      window.setTimeout(() => inputRef.current?.focus(), 20);
    }
  }, [commandPaletteOpen]);

  useEffect(() => {
    setSelectedIndex(0);
  }, [query]);

  if (!commandPaletteOpen) return null;

  return (
    <div
      className="modal-backdrop"
      role="dialog"
      aria-modal="true"
      aria-label="Command Palette"
      onClick={() => setCommandPaletteOpen(false)}
    >
      <div className="modal-card cmd-modal" onClick={(e) => e.stopPropagation()}>
        <div
          style={{
            display: "flex",
            alignItems: "center",
            gap: 8,
            padding: "12px 14px",
            borderBottom: "1px solid var(--border-hairline)",
          }}
        >
          <Search size={15} style={{ color: "var(--accent)", flexShrink: 0 }} />
          <input
            ref={inputRef}
            type="text"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Escape") {
                setCommandPaletteOpen(false);
              } else if (e.key === "ArrowDown") {
                e.preventDefault();
                setSelectedIndex((i) => Math.min(i + 1, Math.max(0, filtered.length - 1)));
              } else if (e.key === "ArrowUp") {
                e.preventDefault();
                setSelectedIndex((i) => Math.max(0, i - 1));
              } else if (e.key === "Enter" && filtered[selectedIndex]) {
                e.preventDefault();
                filtered[selectedIndex].run();
              }
            }}
            placeholder={
              isLiveServerConnected
                ? `Search ${activeTenant} views, items, invoices, proposals, or actions…`
                : "Search real views, parts, invoices, proposals, or UI actions…"
            }
            style={{
              border: "none",
              outline: "none",
              background: "transparent",
              width: "100%",
              fontSize: "var(--text-md)",
            }}
          />
          {isLoadingLiveRecords && (
            <span className="badge badge-neutral" style={{ flexShrink: 0 }}>
              Searching…
            </span>
          )}
          <span className="kbd">ESC</span>
        </div>

        <div className="cmd-list">
          {filtered.length === 0 ? (
            <div style={{ padding: "20px 14px", textAlign: "center", color: "var(--text-muted)" }}>
              No matching views or records.
            </div>
          ) : (
            filtered.map((item, idx) => (
              <button
                key={item.id}
                type="button"
                className={`cmd-item${idx === selectedIndex ? " active" : ""}`}
                onMouseEnter={() => setSelectedIndex(idx)}
                onClick={item.run}
              >
                <div style={{ minWidth: 0 }}>
                  <div style={{ fontWeight: 600, fontSize: "var(--text-sm)" }}>{item.label}</div>
                  <div
                    style={{
                      fontSize: "var(--text-xs)",
                      color: "var(--text-muted)",
                      overflow: "hidden",
                      textOverflow: "ellipsis",
                      whiteSpace: "nowrap",
                    }}
                  >
                    {item.detail}
                  </div>
                </div>
                <span style={{ display: "inline-flex", alignItems: "center", gap: 6, flexShrink: 0 }}>
                  <span className="badge badge-neutral">{item.group}</span>
                  {item.id.startsWith("act-create") ? (
                    <Plus size={12} />
                  ) : item.id.startsWith("act-connect-agent") ? (
                    <Terminal size={12} />
                  ) : item.id.startsWith("act-theme") ? (
                    <SunMoon size={12} />
                  ) : item.id.startsWith("act-inspector") || item.id.startsWith("act-toggle") ? (
                    <SlidersHorizontal size={12} />
                  ) : (
                    <ArrowRight size={12} />
                  )}
                </span>
              </button>
            ))
          )}
        </div>
      </div>
    </div>
  );
}
