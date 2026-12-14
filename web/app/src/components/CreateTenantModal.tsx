import React, { useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { Building2, Check, ChevronDown, X } from "lucide-react";
import { bomcadApi, formatApiError } from "../api/client";
import { useAppState } from "../state/AppStateContext";
import { slugifyTenant } from "../lib/format";
import { getProfileConfig } from "../lib/profiles";
import { BUSINESS_PROFILE_META, type BusinessProfile } from "../types/domain";

const PROFILE_ORDER: BusinessProfile[] = [
  "ag_farm",
  "local_service",
  "smb_general",
  "hardware_d2c",
  "cnc_job_shop",
  "enterprise_mfg",
];

const PROFILE_WORKFLOW_SUMMARY: Record<BusinessProfile, string> = {
  ag_farm:
    "Sets up a Schedule F chart of accounts, Form 943 farm payroll, Form 4136 off-road fuel tax credits, and equipment or livestock depreciation. Opens in Books.",
  local_service:
    "Sets up a service-business chart of accounts, recurring crew routes, batch Friday invoicing, and offline mobile visit logs. Opens in Books.",
  smb_general:
    "Sets up a double-entry chart of accounts, customer invoices, vendor bills, bank reconciliation, checks, 1099 tracking, and year-end CPA exports. Opens in Books.",
  hardware_d2c:
    "Sets up an inventory and Form 1125-A cost-of-goods chart of accounts, 3D CAD parts, bills of materials, 3D print and CNC prep, and landed-cost purchase orders. Opens in Engineering.",
  cnc_job_shop:
    "Sets up a machine-shop chart of accounts, heat-tracked bar stock and remnants, Haas and Fanuc toolpath analysis, shop-floor job costing, AS9102 inspections, and quantity-break quoting. Opens in Operations.",
  enterprise_mfg:
    "Sets up a multi-entity GAAP and IFRS chart of accounts, multi-plant material planning and capacity scheduling, subcontracted stock, and group consolidation. Opens in Operations.",
};

export function CreateTenantModal() {
  const queryClient = useQueryClient();
  const {
    createTenantOpen,
    setCreateTenantOpen,
    tenants,
    setTenants,
    setActiveTenant,
    navigate,
    isLiveServerConnected,
    pushToast,
    reportApiError,
  } = useAppState();

  const [legalName, setLegalName] = useState("");
  const [slug, setSlug] = useState("");
  const [slugTouched, setSlugTouched] = useState(false);
  const [companyCode, setCompanyCode] = useState("US01");
  const [currency, setCurrency] = useState("USD");
  const [fiscalStartMonth, setFiscalStartMonth] = useState(1);
  const [countryIso2, setCountryIso2] = useState("US");
  const [profile, setProfile] = useState<BusinessProfile>("smb_general");
  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState<string | null>(null);

  if (!createTenantOpen) return null;

  const selectedConfig = getProfileConfig(profile, { isLive: isLiveServerConnected });

  const handleLegalNameChange = (value: string) => {
    setLegalName(value);
    if (!slugTouched) {
      setSlug(slugifyTenant(value));
    }
  };

  const resetFormAndClose = () => {
    setCreateTenantOpen(false);
    setLegalName("");
    setSlug("");
    setSlugTouched(false);
    setError(null);
  };

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    const cleanName = legalName.trim();
    const cleanSlug = (slug || slugifyTenant(cleanName)).trim();
    if (!cleanName || !cleanSlug) {
      setError("Company legal name and workspace ID are required.");
      return;
    }

    const normalizedCompany = companyCode.trim().toUpperCase() || "US01";
    const normalizedCountry = countryIso2.trim().toUpperCase() || "US";
    const postCreateDest = getProfileConfig(profile, {
      isLive: isLiveServerConnected,
    }).postCreateDestination;

    setSubmitting(true);
    setError(null);
    try {
      const created = await bomcadApi.createTenant({
        slug: cleanSlug,
        legal_name: cleanName,
        company_code: normalizedCompany,
        business_profile: profile,
        currency,
        fiscal_year_start_month: fiscalStartMonth,
        country_iso2: normalizedCountry,
      });

      const optimisticEntry = {
        ...created.health,
        slug: created.slug,
        legal_name: cleanName,
        business_profile: created.health?.business_profile ?? profile,
      };

      try {
        const refreshed = await bomcadApi.listTenants();
        if (Array.isArray(refreshed.tenants) && refreshed.tenants.length > 0) {
          const hasCreated = refreshed.tenants.some((t) => t.slug === created.slug);
          setTenants(
            hasCreated
              ? refreshed.tenants.map((t) =>
                  t.slug === created.slug && !t.legal_name ? { ...t, legal_name: cleanName } : t,
                )
              : [...refreshed.tenants, optimisticEntry],
          );
        } else {
          setTenants((prev) => [...prev.filter((t) => t.slug !== created.slug), optimisticEntry]);
        }
      } catch {
        setTenants((prev) => [...prev.filter((t) => t.slug !== created.slug), optimisticEntry]);
      }

      setActiveTenant(created.slug);
      navigate(postCreateDest);
      void queryClient.invalidateQueries();
      pushToast({
        tone: "ok",
        title: `Created company ${cleanName}`,
        detail: `${created.coa_accounts_seeded} starter accounts configured for ${BUSINESS_PROFILE_META[profile].label}.`,
      });
      resetFormAndClose();
    } catch (err) {
      if (isLiveServerConnected) {
        const formatted = formatApiError(err);
        setError(`${formatted.title}: ${formatted.message}`);
        reportApiError("Create tenant", err);
      } else if (tenants.some((t) => t.slug === cleanSlug)) {
        setError(`Company '${cleanSlug}' already exists.`);
      } else {
        setTenants((prev) => [
          ...prev,
          {
            slug: cleanSlug,
            legal_name: cleanName,
            business_profile: profile,
            schema_version: 2,
            last_seq: 1,
            event_count: 1,
            companies: [normalizedCompany],
            wal_mode: true,
            reader_pool_size: 4,
          },
        ]);
        setActiveTenant(cleanSlug);
        navigate(postCreateDest);
        pushToast({
          tone: "warn",
          title: `Created preview company ${cleanName}`,
          detail: "Preview mode — start Bomcad locally to save changes to disk.",
        });
        resetFormAndClose();
      }
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <div
      className="modal-backdrop"
      role="dialog"
      aria-modal="true"
      aria-label="Create Company or Tenant"
      onClick={() => setCreateTenantOpen(false)}
    >
      <div
        className="modal-card"
        style={{ maxWidth: 680 }}
        onClick={(e) => e.stopPropagation()}
      >
        <div className="modal-header">
          <div style={{ display: "inline-flex", alignItems: "center", gap: 8, fontWeight: 650 }}>
            <Building2 size={16} style={{ color: "var(--accent)", flexShrink: 0 }} />
            <span>New Company</span>
          </div>
          <button
            type="button"
            className="btn btn-icon btn-ghost"
            onClick={() => setCreateTenantOpen(false)}
            aria-label="Close modal"
          >
            <X size={15} />
          </button>
        </div>

        <form onSubmit={handleSubmit}>
          <div className="modal-body">
            {error && <div className="banner banner-error">{error}</div>}

            <div className="form-grid">
              <div className="field">
                <label htmlFor="tenant-legal-name">Company Legal Name</label>
                <input
                  id="tenant-legal-name"
                  className="input"
                  required
                  value={legalName}
                  onChange={(e) => handleLegalNameChange(e.target.value)}
                  placeholder="e.g. Heartland Precision Machining LLC"
                />
              </div>
              <div className="field">
                <label htmlFor="tenant-slug">Workspace ID</label>
                <input
                  id="tenant-slug"
                  className="input mono"
                  required
                  value={slug}
                  onChange={(e) => {
                    setSlugTouched(true);
                    setSlug(e.target.value);
                  }}
                  placeholder="heartland-precision"
                />
              </div>
            </div>

            <div className="field">
              <label>Business Type (sets up your chart of accounts, tax forms, and workflows)</label>
              <div
                style={{
                  display: "grid",
                  gridTemplateColumns: "repeat(auto-fit, minmax(275px, 1fr))",
                  gap: 8,
                  marginTop: 4,
                }}
              >
                {PROFILE_ORDER.map((key) => {
                  const meta = BUSINESS_PROFILE_META[key];
                  const cfg = getProfileConfig(key, { isLive: true });
                  const selected = profile === key;
                  return (
                    <button
                      key={key}
                      type="button"
                      data-testid={`profile-option-${key}`}
                      aria-pressed={selected}
                      onClick={() => setProfile(key)}
                      style={{
                        textAlign: "left",
                        padding: "10px 12px",
                        borderRadius: "var(--radius-md)",
                        border: selected
                          ? "1.5px solid var(--accent)"
                          : "1px solid var(--border-hairline)",
                        background: selected ? "var(--accent-subtle)" : "var(--bg-panel)",
                        cursor: "pointer",
                        display: "flex",
                        flexDirection: "column",
                        gap: 4,
                      }}
                    >
                      <div
                        style={{
                          display: "flex",
                          alignItems: "center",
                          justifyContent: "space-between",
                          gap: 6,
                          fontWeight: 650,
                          fontSize: "var(--text-sm)",
                        }}
                      >
                        <span>{meta.label}</span>
                        {selected && <Check size={14} style={{ color: "var(--accent)", flexShrink: 0 }} />}
                      </div>
                      <span style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                        {PROFILE_WORKFLOW_SUMMARY[key]}
                      </span>
                      <div
                        style={{
                          display: "flex",
                          alignItems: "center",
                          justifyContent: "space-between",
                          gap: 6,
                          flexWrap: "wrap",
                          marginTop: 2,
                        }}
                      >
                        <span className="badge badge-neutral">{cfg.copy.taxScheduleLabel}</span>
                      </div>
                      <span className="mono" style={{ fontSize: 10.5, color: "var(--text-muted)" }}>
                        {meta.coaHighlight}
                      </span>
                    </button>
                  );
                })}
              </div>
            </div>

            <details
              style={{
                border: "1px solid var(--border-hairline)",
                borderRadius: "var(--radius-md)",
                padding: "8px 10px",
                background: "var(--bg-panel)",
              }}
            >
              <summary
                style={{
                  cursor: "pointer",
                  display: "flex",
                  alignItems: "center",
                  justifyContent: "space-between",
                  fontSize: "var(--text-xs)",
                  fontWeight: 650,
                  color: "var(--text-secondary)",
                  listStyle: "none",
                }}
              >
                <span style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
                  <ChevronDown size={13} />
                  <span>Advanced Settings (Company Code, Currency, Fiscal Year)</span>
                </span>
                <span className="mono" style={{ color: "var(--text-muted)" }}>
                  {companyCode.trim().toUpperCase() || "US01"} · {currency} · FY M{fiscalStartMonth} ·{" "}
                  {countryIso2.trim().toUpperCase() || "US"}
                </span>
              </summary>
              <div className="form-grid" style={{ marginTop: 10 }}>
                <div className="field">
                  <label htmlFor="tenant-co-code">Company Code</label>
                  <input
                    id="tenant-co-code"
                    className="input mono"
                    value={companyCode}
                    onChange={(e) => setCompanyCode(e.target.value)}
                  />
                </div>
                <div className="field">
                  <label htmlFor="tenant-currency">Currency</label>
                  <select
                    id="tenant-currency"
                    className="select"
                    value={currency}
                    onChange={(e) => setCurrency(e.target.value)}
                  >
                    <option value="USD">USD — US Dollar</option>
                    <option value="EUR">EUR — Euro</option>
                    <option value="GBP">GBP — British Pound</option>
                    <option value="CAD">CAD — Canadian Dollar</option>
                  </select>
                </div>
                <div className="field">
                  <label htmlFor="tenant-fy">Fiscal Year Start Month</label>
                  <select
                    id="tenant-fy"
                    className="select"
                    value={fiscalStartMonth}
                    onChange={(e) => setFiscalStartMonth(Number(e.target.value))}
                  >
                    {Array.from({ length: 12 }, (_, i) => i + 1).map((m) => (
                      <option key={m} value={m}>
                        Month {m}
                      </option>
                    ))}
                  </select>
                </div>
                <div className="field">
                  <label htmlFor="tenant-country">Country</label>
                  <input
                    id="tenant-country"
                    className="input mono"
                    maxLength={2}
                    value={countryIso2}
                    onChange={(e) => setCountryIso2(e.target.value)}
                  />
                </div>
              </div>
            </details>

            <div
              style={{
                fontSize: "var(--text-xs)",
                color: "var(--text-secondary)",
                display: "flex",
                alignItems: "center",
                justifyContent: "space-between",
                gap: 8,
                flexWrap: "wrap",
              }}
            >
              <span>
                Tax Schedule: <strong>{selectedConfig.copy.taxScheduleLabel}</strong>
              </span>
              <span>
                Starting Workspace:{" "}
                <strong style={{ textTransform: "capitalize" }}>{selectedConfig.defaultArea}</strong>
              </span>
            </div>
          </div>

          <div className="modal-footer">
            <button
              type="button"
              className="btn"
              onClick={() => setCreateTenantOpen(false)}
            >
              Cancel
            </button>
            <button type="submit" className="btn btn-primary" disabled={submitting}>
              {submitting ? "Creating…" : "Create Company"}
            </button>
          </div>
        </form>
      </div>
    </div>
  );
}
