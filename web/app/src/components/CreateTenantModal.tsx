import React, { useState } from "react";
import { Building2, Check, X } from "lucide-react";
import { bomcadApi, formatApiError } from "../api/client";
import { useAppState } from "../state/AppStateContext";
import { slugifyTenant } from "../lib/format";
import { BUSINESS_PROFILE_META, type BusinessProfile } from "../types/domain";

const PROFILE_ORDER: BusinessProfile[] = [
  "ag_farm",
  "local_service",
  "smb_general",
  "hardware_d2c",
  "cnc_job_shop",
  "enterprise_mfg",
];

export function CreateTenantModal() {
  const {
    createTenantOpen,
    setCreateTenantOpen,
    tenants,
    setTenants,
    setActiveTenant,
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
  const [profile, setProfile] = useState<BusinessProfile>("cnc_job_shop");
  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState<string | null>(null);

  if (!createTenantOpen) return null;

  const handleLegalNameChange = (value: string) => {
    setLegalName(value);
    if (!slugTouched) {
      setSlug(slugifyTenant(value));
    }
  };

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    const cleanName = legalName.trim();
    const cleanSlug = (slug || slugifyTenant(cleanName)).trim();
    if (!cleanName || !cleanSlug) {
      setError("Company legal name and tenant slug are required.");
      return;
    }

    setSubmitting(true);
    setError(null);
    try {
      const created = await bomcadApi.createTenant({
        slug: cleanSlug,
        legal_name: cleanName,
        company_code: companyCode.trim().toUpperCase() || "US01",
        business_profile: profile,
        currency,
        fiscal_year_start_month: fiscalStartMonth,
        country_iso2: countryIso2.trim().toUpperCase() || "US",
      });
      setTenants((prev) => [
        ...prev.filter((t) => t.slug !== created.slug),
        { ...created.health, slug: created.slug, legal_name: cleanName },
      ]);
      setActiveTenant(created.slug);
      pushToast({
        tone: "ok",
        title: `Created vault ${cleanName}`,
        detail: `${created.coa_accounts_seeded} COA accounts seeded for ${BUSINESS_PROFILE_META[profile].label}.`,
      });
      setCreateTenantOpen(false);
      setLegalName("");
      setSlug("");
      setSlugTouched(false);
    } catch (err) {
      if (isLiveServerConnected) {
        const formatted = formatApiError(err);
        setError(`${formatted.title}: ${formatted.message}`);
        reportApiError("Create tenant", err);
      } else if (tenants.some((t) => t.slug === cleanSlug)) {
        setError(`Tenant '${cleanSlug}' already exists.`);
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
            companies: [companyCode.trim().toUpperCase() || "US01"],
            wal_mode: true,
            reader_pool_size: 4,
          },
        ]);
        setActiveTenant(cleanSlug);
        pushToast({
          tone: "warn",
          title: `Provisioned local preview vault ${cleanSlug}`,
          detail: "Local Studio Preview mode — start bomcad serve to persist to SQLite WAL.",
        });
        setCreateTenantOpen(false);
        setLegalName("");
        setSlug("");
        setSlugTouched(false);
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
        style={{ maxWidth: 660 }}
        onClick={(e) => e.stopPropagation()}
      >
        <div className="modal-header">
          <div style={{ display: "inline-flex", alignItems: "center", gap: 8, fontWeight: 650 }}>
            <Building2 size={16} style={{ color: "var(--accent)" }} />
            <span>Create Company / Tenant Vault</span>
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
                <label htmlFor="tenant-slug">Vault Slug (isolated SQLite WAL)</label>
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

            <div className="form-grid">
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
                <label htmlFor="tenant-currency">Functional Currency</label>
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
                <label htmlFor="tenant-country">Country (ISO-2)</label>
                <input
                  id="tenant-country"
                  className="input mono"
                  maxLength={2}
                  value={countryIso2}
                  onChange={(e) => setCountryIso2(e.target.value)}
                />
              </div>
            </div>

            <div className="field">
              <label>Business Profile (seeds tailored Chart of Accounts & workflows)</label>
              <div
                style={{
                  display: "grid",
                  gridTemplateColumns: "repeat(auto-fit, minmax(260px, 1fr))",
                  gap: 8,
                  marginTop: 4,
                }}
              >
                {PROFILE_ORDER.map((key) => {
                  const meta = BUSINESS_PROFILE_META[key];
                  const selected = profile === key;
                  return (
                    <button
                      key={key}
                      type="button"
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
                        {selected && <Check size={14} style={{ color: "var(--accent)" }} />}
                      </div>
                      <span style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                        {meta.description}
                      </span>
                      <span className="mono" style={{ fontSize: 10.5, color: "var(--text-muted)" }}>
                        {meta.coaHighlight}
                      </span>
                    </button>
                  );
                })}
              </div>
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
              {submitting ? "Provisioning…" : "Create Vault & Seed COA"}
            </button>
          </div>
        </form>
      </div>
    </div>
  );
}
