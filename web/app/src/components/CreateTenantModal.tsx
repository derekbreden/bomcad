import React, { useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { X } from "lucide-react";
import { bomcadApi, formatApiError } from "../api/client";
import { useAppState } from "../state/AppStateContext";
import { BUSINESS_TYPES } from "../lib/businessTypes";
import { slugifyTenant } from "../lib/format";
import { studioFor } from "../lib/studios";
import { getProfileConfig } from "../lib/profiles";
import type { BusinessProfile, TenantSummary } from "../types/domain";

const MONTHS = [
  "January",
  "February",
  "March",
  "April",
  "May",
  "June",
  "July",
  "August",
  "September",
  "October",
  "November",
  "December",
];

export function CreateTenantModal() {
  const queryClient = useQueryClient();
  const { destination, createTenantOpen, setCreateTenantOpen, setTenants, setActiveTenant, navigate, isLiveServerConnected, pushToast } =
    useAppState();

  const [name, setName] = useState("");
  const [profile, setProfile] = useState<BusinessProfile>("smb_general");
  const [companyCode, setCompanyCode] = useState("US01");
  const [currency, setCurrency] = useState("USD");
  const [fiscalStartMonth, setFiscalStartMonth] = useState(1);
  const [country, setCountry] = useState("US");
  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState<string | null>(null);

  if (!createTenantOpen) return null;

  const close = () => {
    setCreateTenantOpen(false);
    setName("");
    setError(null);
  };

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    const cleanName = name.trim();
    if (!isLiveServerConnected) {
      setError(`Bomcad couldn't reach its server, so ${cleanName} wasn't added.`);
      return;
    }
    setSubmitting(true);
    setError(null);
    try {
      const created = await bomcadApi.createTenant({
        slug: slugifyTenant(cleanName),
        legal_name: cleanName,
        company_code: companyCode.trim().toUpperCase() || "US01",
        business_profile: profile,
        currency,
        fiscal_year_start_month: fiscalStartMonth,
        country_iso2: country.trim().toUpperCase() || "US",
      });
      const entry = { ...created.health, slug: created.slug, legal_name: cleanName, business_profile: profile } as TenantSummary;
      try {
        const res = await bomcadApi.listTenants();
        const list = Array.isArray(res.tenants) ? res.tenants : [];
        setTenants(list.some((t) => t.slug === created.slug) ? list : [...list, entry]);
      } catch {
        setTenants((prev) => [...prev.filter((t) => t.slug !== created.slug), entry]);
      }
      setActiveTenant(created.slug);
      navigate(studioFor(destination) ? destination : getProfileConfig(profile, { isLive: true }).postCreateDestination);
      void queryClient.invalidateQueries();
      pushToast({ tone: "ok", title: `${cleanName} is ready` });
      close();
    } catch (err) {
      setError(formatApiError(err).message);
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <div className="modal-backdrop" role="dialog" aria-modal="true" aria-label="Add a company" onClick={close}>
      <div className="modal-card" style={{ maxWidth: 620 }} onClick={(e) => e.stopPropagation()}>
        <div className="modal-header">
          <span style={{ fontWeight: 650 }}>Add a company</span>
          <button type="button" className="btn btn-icon btn-ghost" onClick={close} aria-label="Close">
            <X size={15} />
          </button>
        </div>

        <form onSubmit={handleSubmit}>
          <div className="modal-body welcome-form">
            {error && (
              <div className="banner banner-error" role="alert">
                {error}
              </div>
            )}
            <div className="field">
              <label htmlFor="tenant-legal-name">Company name</label>
              <input
                id="tenant-legal-name"
                className="input"
                value={name}
                onChange={(e) => setName(e.target.value)}
                autoComplete="organization"
                required
                autoFocus
              />
            </div>
            <fieldset className="field welcome-types">
              <legend>What it does</legend>
              {BUSINESS_TYPES.map((type) => (
                <button
                  key={type.id}
                  type="button"
                  role="radio"
                  aria-checked={profile === type.id}
                  data-testid={`profile-option-${type.id}`}
                  className={profile === type.id ? "sample-card selected" : "sample-card"}
                  onClick={() => setProfile(type.id)}
                >
                  <span className="welcome-choice-title">{type.title}</span>
                  <span className="welcome-choice-detail">{type.summary}</span>
                </button>
              ))}
            </fieldset>
            <details className="welcome-more">
              <summary>More settings</summary>
              <div className="form-grid" style={{ marginTop: 10 }}>
                <div className="field">
                  <label htmlFor="tenant-co-code">Company code</label>
                  <input
                    id="tenant-co-code"
                    className="input mono"
                    value={companyCode}
                    onChange={(e) => setCompanyCode(e.target.value)}
                  />
                </div>
                <div className="field">
                  <label htmlFor="tenant-currency">Currency</label>
                  <select id="tenant-currency" className="select" value={currency} onChange={(e) => setCurrency(e.target.value)}>
                    <option value="USD">US dollar</option>
                    <option value="EUR">Euro</option>
                    <option value="GBP">British pound</option>
                    <option value="CAD">Canadian dollar</option>
                  </select>
                </div>
                <div className="field">
                  <label htmlFor="tenant-fy">Fiscal year starts in</label>
                  <select
                    id="tenant-fy"
                    className="select"
                    value={fiscalStartMonth}
                    onChange={(e) => setFiscalStartMonth(Number(e.target.value))}
                  >
                    {MONTHS.map((month, i) => (
                      <option key={month} value={i + 1}>
                        {month}
                      </option>
                    ))}
                  </select>
                </div>
                <div className="field">
                  <label htmlFor="tenant-country">Country code</label>
                  <input
                    id="tenant-country"
                    className="input mono"
                    maxLength={2}
                    value={country}
                    onChange={(e) => setCountry(e.target.value)}
                  />
                </div>
              </div>
            </details>
          </div>

          <div className="modal-footer">
            <button type="button" className="btn" onClick={close}>
              Cancel
            </button>
            <button type="submit" className="btn btn-primary" disabled={submitting || !name.trim()}>
              {submitting ? "Adding…" : "Add company"}
            </button>
          </div>
        </form>
      </div>
    </div>
  );
}
