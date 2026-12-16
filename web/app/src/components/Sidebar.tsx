import { resolveRouteTarget } from "../lib/routing";
import { emitNavHints } from "../lib/navHints";
import { useServerStatus } from "../api/useServerStatus";
import React, { useRef, useState } from "react";
import {
  Activity,
  ArrowDownLeft,
  ArrowUpRight,
  CalendarDays,
  Boxes,
  Box,
  CheckSquare,
  ChevronDown,
  ChevronsUpDown,
  Cpu,
  Database,
  FileText,
  FolderOpen,
  LayoutGrid,
  FileBarChart2,
  Flag,
  GitCompare,
  Inbox,
  Landmark,
  Layers,
  LayoutDashboard,
  Link2,
  Plus,
  Ruler,
  Scale,
  ShieldCheck,
  ShoppingBag,
  ShoppingCart,
  Wrench,
} from "lucide-react";
import { useAppState } from "../state/AppStateContext";
import { useAttentionCounts } from "../state/attention";
import { companyPages, DEST_SAP_TCODE, studioFor, studios, startsFor } from "../lib/studios";
import { inBrowserSample, sampleAt, samplePages } from "../lib/browserSample";
import { StudioIcon } from "./StudioIcon";
import { useShowSapCodes } from "../lib/preferences";
import { getDestinationDisplayLabel } from "../lib/profiles";
import {
  DESTINATIONS,
  type DestinationId,
} from "../types/domain";

const DEST_ICON: Record<DestinationId, React.ReactNode> = {
  "eng.parts": <Box size={15} />,
  "eng.cnc": <Cpu size={15} />,
  "eng.materials": <Layers size={15} />,
  "eng.fit": <Ruler size={15} />,
  "eng.eco": <GitCompare size={15} />,
  "ops.overview": <LayoutDashboard size={15} />,
  "ops.review": <Inbox size={15} />,
  "ops.planning": <Activity size={15} />,
  "ops.inventory": <Boxes size={15} />,
  "ops.purchasing": <ShoppingBag size={15} />,
  "ops.mes": <Wrench size={15} />,
  "ops.quality": <ShieldCheck size={15} />,
  "ops.sales": <ShoppingCart size={15} />,
  "ops.escalations": <Flag size={15} />,
  "ops.quotes": <FileText size={15} />,
  "work.jobs": <CalendarDays size={15} />,
  "work.projects": <FolderOpen size={15} />,
  "work.issues": <CheckSquare size={15} />,
  "ops.master": <Database size={15} />,
  "ops.integrations": <Link2 size={15} />,
  "books.overview": <LayoutDashboard size={15} />,
  "books.money-in": <ArrowDownLeft size={15} />,
  "books.money-out": <ArrowUpRight size={15} />,
  "books.banking": <Landmark size={15} />,
  "books.reports": <FileBarChart2 size={15} />,
  "books.assets-tax": <Scale size={15} />,
};

function getCompanyInitials(name: string): string {
  const cleaned = name.replace(/\([^)]*\)/g, " ").trim();
  const parts = cleaned
    .split(/[\s._-]+/)
    .map((p) => p.replace(/[^a-zA-Z0-9]/g, ""))
    .filter(Boolean);
  if (parts.length === 0) return "B";
  if (parts.length === 1) return parts[0].slice(0, 2).toUpperCase();
  return `${parts[0][0]}${parts[1][0]}`.toUpperCase();
}

export function Sidebar() {
  const hosted = useServerStatus(false).data?.hosted;
  const {
    destination, navigate, setSidebarOpen, tenants, activeTenant, activeTenantObj,
    activeTenantProfile, switchCompany, setCreateTenantOpen, isLiveServerConnected, hanaMeta,
  } = useAppState();
  const [showSapCodes] = useShowSapCodes();
  const attention = useAttentionCounts();
  const studio = studioFor(destination);
  const [choosing, setChoosing] = useState(false);
  const [more, setMore] = useState(false);
  const switcher = useRef<HTMLButtonElement>(null);
  const company = activeTenantObj?.legal_name || activeTenant || "Company";
  const showStudios = choosing || !studio;
  const shop = inBrowserSample && activeTenantProfile === "smb_general";
  const sampleIncome = shop ? "Counter sales" : "Job invoices";
  const showShop = !inBrowserSample && studio?.id === "tickets" &&
    (activeTenantProfile === "local_service" || activeTenantProfile === "ag_farm") &&
    destination !== "ops.quality" && destination !== "ops.mes";
  const waiting = studios.reduce((n, item) => item === studio ? n :
    item.pages.reduce((count, page) => count + (attention[page] ?? 0), n), 0);
  const open = (id: DestinationId) => {
    setChoosing(false);
    setMore(false);
    navigate(id);
    if (window.innerWidth <= 780) setSidebarOpen(false);
  };
  const pageButton = (id: DestinationId) => {
    const page = DESTINATIONS.find(d => d.id === id);
    if (!page || (inBrowserSample && !samplePages.includes(id))) return null;
    const label = getDestinationDisplayLabel(id, page.label, activeTenantProfile, isLiveServerConnected || inBrowserSample);
    const example = inBrowserSample ? sampleAt(id, activeTenant) : null;
    const other = example && example.slug !== activeTenant ? example.legal_name : null;
    const tcode = DEST_SAP_TCODE[id];
    const count = inBrowserSample ? 0 : attention[id] ?? 0;
    return (
      <button key={id} type="button" className={`nav-item${id === destination ? " active" : ""}`}
        data-testid={`sidebar-${id}`} aria-current={id === destination ? "page" : undefined}
        onClick={() => open(id)} title={page.description}>
        {DEST_ICON[id]}
        <span className="nav-item-text">{inBrowserSample && id === "books.money-in" ? sampleIncome : label}
          {other && <small className="nav-sample-company">{other}</small>}
        </span>
        {showSapCodes && tcode && <span className="nav-tcode mono" data-testid={`sidebar-tcode-${id}`}>{tcode}</span>}
        {count > 0 && <span className="nav-count nav-count--warn" data-testid={`sidebar-count-${id}`}>{count}</span>}
      </button>
    );
  };

  return (
    <aside className="sidebar" aria-label="Primary workspace navigation" onKeyDown={event => {
      if (event.key === "Escape" && choosing) {
        setChoosing(false);
        switcher.current?.focus();
      }
    }}>
      <div className="company-switcher-bar">
        {inBrowserSample ? (
          <strong className="sample-company">{company}</strong>
        ) : (
          <>
            <div className="company-switcher-select-wrap">
              <span className="company-badge" aria-hidden="true">{getCompanyInitials(company)}</span>
              <span className="company-title" aria-hidden="true">{company}</span>
              <select className="company-switcher-native" aria-label="Company scope selector"
                title={company} value={activeTenant} onChange={event => switchCompany(event.target.value)}>
                {tenants.map(t => <option key={t.slug} value={t.slug}>{t.legal_name || t.slug}</option>)}
              </select>
              <span className="company-chevron" aria-hidden="true"><ChevronDown size={12} /></span>
            </div>
            {!hosted && (
              <button type="button" className="icon-btn" title="Add a company"
                aria-label="Add a company" onClick={() => setCreateTenantOpen(true)}>
                <Plus size={14} />
              </button>
            )}
          </>
        )}
      </div>
      {hanaMeta.active && (
        <div className="sidebar-hana-strip">
          <span className="mono" data-testid="sidebar-hana-mandt">{hanaMeta.sourceSystem} · MANDT {hanaMeta.mandt}</span>
          <span data-testid="sidebar-pii-masked" className={hanaMeta.piiMasked ? undefined : "sidebar-hana-warn"}>
            {hanaMeta.piiMasked ? "Personal data masked" : "Personal data shown"}
          </span>
        </div>
      )}
      <nav className="nav-scroll" aria-label={`${studio?.title ?? "Company"} destinations`}>
        {studio && (
          <button type="button" ref={switcher} className="studio-option studio-current" aria-expanded={choosing}
            aria-label={`Switch studio, currently ${studio.title}`} data-testid="studio-switcher"
            onClick={() => setChoosing(open => !open)}>
            <StudioIcon id={studio.id} size={39} />
            <span><small>Studio</small>{studio.title}</span>
            <ChevronsUpDown size={16} />
          </button>
        )}
        {!showStudios && studio.pages.map(id =>
          showShop && !more && (id === "ops.quality" || id === "ops.mes") ? null : pageButton(id))}
        {!showStudios && showShop && (
          <button type="button" className="nav-item" aria-expanded={more} onClick={() => setMore(current => !current)}>
            <ChevronDown />Shop &amp; quality
          </button>
        )}
        {showStudios && (
          <div className="studio-choices">
            {!studio && <div className="nav-section-label">Studios</div>}
            {studios.map(item => {
              const entry = shop && item.id === "bom" ? "ops.inventory"
                : inBrowserSample && item.id === "books" && (shop || activeTenantProfile === "local_service")
                  ? "books.money-in" : item.pages[0];
              const count = inBrowserSample ? 0 : item.pages.reduce((n, id) => n + (attention[id] ?? 0), 0);
              const direct = startsFor(item).filter(start => ["inventory", "software", "quotes"].includes(start.id));
              return (
                <div className="studio-group" key={item.id}>
                  <button type="button" className="studio-option" data-testid={`studio-${item.id}`}
                    aria-current={studio === item ? "true" : undefined} onClick={() => open(entry)}>
                    <StudioIcon id={item.id} size={32} />
                    <span>{item.title}<small>{entry === "books.money-in" ? "Review " + sampleIncome.toLowerCase() : item.task}</small></span>
                    {count > 0 && <b className="nav-count nav-count--warn" data-testid={`studio-count-${item.id}`}>{count}</b>}
                  </button>
                  {direct.map(start => (
                    <button key={start.id} type="button" className="studio-shortcut" data-testid={`start-${start.id}`}
                      onClick={() => {
                        const hints = resolveRouteTarget(start.route).navHints;
                        if (inBrowserSample && hints) emitNavHints(hints);
                        open(start.page);
                      }}>{start.page === "work.issues" && !inBrowserSample ? "Ticket board" : start.label}</button>
                  ))}
                </div>
              );
            })}
          </div>
        )}
        {studio && !showStudios && (
          <button type="button" className="nav-item studio-browse" onClick={() => { setChoosing(true); switcher.current?.focus(); }}>
            <LayoutGrid />All studios
            {!inBrowserSample && waiting > 0 && <span className="nav-count nav-count--warn">{waiting}</span>}
          </button>
        )}
        {!inBrowserSample && (
          <div className="company-tools">
            <div className="nav-section-label">Company</div>
            {companyPages.map(pageButton)}
          </div>
        )}
      </nav>
    </aside>
  );
}
