/**
 * Honest ⌘K Command Palette
 * Searches ONLY real implemented destinations, active records, and workspace actions.
 * Zero broken or ghost SAP T-codes.
 */

import { useEffect, useMemo, useRef, useState } from "react";
import { ArrowRight, Plus, Search, SlidersHorizontal, SunMoon } from "lucide-react";
import { useAppState } from "../state/AppStateContext";
import { DESTINATIONS } from "../types/domain";
import { DEMO_ENGINEERING_PARTS, DEMO_INVOICES, DEMO_PROPOSALS } from "../data/demoWorkspace";

interface CommandEntry {
  id: string;
  group: string;
  label: string;
  detail: string;
  keywords: string;
  run: () => void;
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
    inspect,
    activeTenant,
  } = useAppState();

  const [query, setQuery] = useState("");
  const [selectedIndex, setSelectedIndex] = useState(0);
  const inputRef = useRef<HTMLInputElement | null>(null);

  const entries = useMemo<CommandEntry[]>(() => {
    const destEntries: CommandEntry[] = DESTINATIONS.map((d) => ({
      id: `dest-${d.id}`,
      group: d.area.toUpperCase(),
      label: d.label,
      detail: d.description,
      keywords: `${d.area} ${d.label} ${d.route} ${d.description}`.toLowerCase(),
      run: () => {
        navigate(d.id);
        setCommandPaletteOpen(false);
      },
    }));

    const partEntries: CommandEntry[] = DEMO_ENGINEERING_PARTS.map((p) => ({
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

    const invoiceEntries: CommandEntry[] = DEMO_INVOICES.map((inv) => ({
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

    const proposalEntries: CommandEntry[] = DEMO_PROPOSALS.map((prop) => ({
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

    const actions: CommandEntry[] = [
      {
        id: "act-create-tenant",
        group: "ACTIONS",
        label: "Create New Company / Tenant Vault",
        detail: "Provision isolated SQLite WAL vault with industry COA template",
        keywords: "create company tenant new vault schedule f farm cnc smb",
        run: () => {
          setCommandPaletteOpen(false);
          setCreateTenantOpen(true);
        },
      },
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

    return [...destEntries, ...actions, ...partEntries, ...invoiceEntries, ...proposalEntries];
  }, [
    activeTenant,
    density,
    inspect,
    navigate,
    setCommandPaletteOpen,
    setCreateTenantOpen,
    setDensity,
    setInspectorOpen,
    setTheme,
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
            placeholder="Search real views, parts, invoices, proposals, or UI actions…"
            style={{
              border: "none",
              outline: "none",
              background: "transparent",
              width: "100%",
              fontSize: "var(--text-md)",
            }}
          />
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
                  ) : item.id.startsWith("act-theme") ? (
                    <SunMoon size={12} />
                  ) : item.id.startsWith("act-inspector") ? (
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
