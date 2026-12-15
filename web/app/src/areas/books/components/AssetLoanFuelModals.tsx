import React, { useEffect, useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { AlertTriangle, Fuel, Landmark, Scale } from "lucide-react";
import { DrawerModal } from "../../../components/DrawerModal";
import { rememberAnnualPosting } from "../reportPeriod";
import { LoadErrorBanner } from "./LoadErrorBanner";
import { bomcadApi, formatApiError } from "../../../api/client";
import { formatMoney, formatShortDate, parseDecimal, todayIsoDate } from "../../../lib/format";
import { useAppState } from "../../../state/AppStateContext";

export interface RegisterFixedAssetModalProps {
  open: boolean;
  onClose: () => void;
  existingAssets: Array<{ inServiceDate: string; costBasis: string; macrsClass: string }>;
  isAgFarm: boolean;
}

const MACRS_OPTIONS = [
  { value: "macrs3", label: "MACRS 3-Year (Breeding hogs, specialty tools)" },
  { value: "macrs5", label: "MACRS 5-Year (New farm machinery & equipment [post-2017], trucks, breeding cattle)" },
  { value: "macrs7", label: "MACRS 7-Year (Used farm machinery & equipment, grain bins, CNC mills)" },
  { value: "macrs10", label: "MACRS 10-Year (Single-purpose ag structures, fruit/nut trees & vines)" },
  { value: "macrs15", label: "MACRS 15-Year (Land improvements, drainage tile, wells)" },
  { value: "macrs20", label: "MACRS 20-Year (Farm buildings, machine sheds)" },
  { value: "macrs27_5", label: "MACRS 27.5-Year (Residential rental real property)" },
  { value: "macrs39", label: "MACRS 39-Year (Commercial / shop real property)" },
  { value: "section179", label: "Section 179 Immediate Expensing" },
  { value: "straight_line", label: "Straight-Line Book Depreciation" },
] as const;

function defaultDecliningBalancePct(
  method: string,
  inServiceDate: string,
  isAgFarm: boolean,
): 150 | 200 {
  if (method === "macrs15" || method === "macrs20") return 150;
  const year = Number(inServiceDate.slice(0, 4));
  if (isAgFarm && Number.isFinite(year) && year > 0 && year < 2018) return 150;
  return 200;
}

function defaultTaxRegimeForYear(year: number): "obbba_2025" | "tcja_phase_down" {
  return year >= 2025 ? "obbba_2025" : "tcja_phase_down";
}

interface LiveCoaAccount {
  code: string;
  name: string;
  role: string;
  type: string;
}

function useLiveActiveAccounts(activeTenant: string, enabled: boolean): LiveCoaAccount[] {
  const coaQuery = useQuery({
    queryKey: ["books-accounts", activeTenant],
    queryFn: () => bomcadApi.booksOp<unknown>(activeTenant, "books.accounts.list", {}),
    enabled,
    retry: false,
  });
  return useMemo(() => {
    const raw = coaQuery.data;
    const list = Array.isArray(raw)
      ? raw
      : raw && typeof raw === "object" && Array.isArray((raw as Record<string, unknown>).accounts)
        ? ((raw as Record<string, unknown>).accounts as unknown[])
        : [];
    return (list as Array<Record<string, unknown>>)
      .filter((a) => a && typeof a.code === "string" && a.active !== false)
      .map((a) => ({
        code: String(a.code),
        name: String(a.name ?? `GL ${String(a.code)}`),
        role: String(a.role ?? "").toLowerCase(),
        type: String(a.account_type ?? "").toLowerCase(),
      }));
  }, [coaQuery.data]);
}

export function RegisterFixedAssetModal({
  open,
  onClose,
  existingAssets,
  isAgFarm,
}: RegisterFixedAssetModalProps) {
  const { activeTenant, isLiveServerConnected, liveAuthenticated, pushToast, reportApiError } =
    useAppState();
  const queryClient = useQueryClient();
  const liveActiveAccounts = useLiveActiveAccounts(activeTenant, liveAuthenticated && open);

  const liveFixedAssetAccounts = useMemo<Array<{ code: string; name: string }>>(
    () =>
      liveActiveAccounts
        .filter(
          (a) =>
            a.role === "fixed_asset" ||
            (a.type.includes("asset") && (a.code.startsWith("15") || a.code.startsWith("16"))),
        )
        .map((a) => ({ code: a.code, name: a.name })),
    [liveActiveAccounts],
  );

  const fundingAccountOptions = useMemo<Array<{ code: string; label: string }>>(() => {
    const liveByCode = new Map(liveActiveAccounts.map((a) => [a.code, a]));
    const defaults: Array<{ code: string; fallbackLabel: string }> = [
      { code: "1100", fallbackLabel: "1100 — Paid Cash from Checking" },
      { code: "1110", fallbackLabel: isAgFarm ? "1110 — Farm Savings" : "1110 — Reserve / Savings" },
      {
        code: "2050",
        fallbackLabel: isAgFarm ? "2050 — Farm Credit Card" : "2050 — Business Credit Card",
      },
      { code: "2500", fallbackLabel: "2500 — Financed via Equipment Loan" },
      ...(isAgFarm
        ? [
            { code: "2510", fallbackLabel: "2510 — Farm Credit Operating LOC" },
            { code: "2520", fallbackLabel: "2520 — Combine & Machinery Term Loan" },
            { code: "2530", fallbackLabel: "2530 — Farmland Mortgage Payable" },
          ]
        : []),
    ];
    const seen = new Set<string>();
    const options: Array<{ code: string; label: string }> = [];
    for (const def of defaults) {
      seen.add(def.code);
      const live = liveByCode.get(def.code);
      options.push({
        code: def.code,
        label: live ? `${live.code} — ${live.name}` : def.fallbackLabel,
      });
    }
    const fundingRoles = new Set(["bank", "credit_card", "loan", "term_loan", "operating_loc"]);
    for (const acct of liveActiveAccounts) {
      if (seen.has(acct.code)) continue;
      const isFundingCode =
        (acct.code.startsWith("11") && acct.code !== "1120" && acct.code !== "1150") ||
        acct.code.startsWith("25") ||
        acct.code === "2310" ||
        acct.code === "2050";
      if (fundingRoles.has(acct.role) || isFundingCode) {
        seen.add(acct.code);
        options.push({ code: acct.code, label: `${acct.code} — ${acct.name}` });
      }
    }
    return options;
  }, [liveActiveAccounts, isAgFarm]);

  const resolveDefaultAssetAccount = (cat: string): string => {
    const preferredOrder =
      cat === "livestock"
        ? ["1520", "1500", "1510"]
        : cat === "building" || cat === "land_improvement"
          ? ["1510", "1500", "1520"]
          : ["1500", "1510", "1520"];
    if (liveFixedAssetAccounts.length > 0) {
      for (const code of preferredOrder) {
        if (liveFixedAssetAccounts.some((a) => a.code === code)) return code;
      }
      return liveFixedAssetAccounts[0].code;
    }
    return preferredOrder[0];
  };

  const [assetId, setAssetId] = useState(() => `FA-${todayIsoDate().replace(/-/g, "")}-01`);
  const [name, setName] = useState("");
  const [category, setCategory] = useState("equipment");
  const [inServiceDate, setInServiceDate] = useState(todayIsoDate);
  const [costBasis, setCostBasis] = useState("45000.00");
  const [salvageValue, setSalvageValue] = useState("0.00");
  const [method, setMethod] = useState("macrs7");
  const [decliningBalancePct, setDecliningBalancePct] = useState<150 | 200>(() =>
    defaultDecliningBalancePct("macrs7", todayIsoDate(), isAgFarm),
  );
  const [dbPctTouched, setDbPctTouched] = useState(false);
  const [sec179Election, setSec179Election] = useState("0.00");
  const [bonusElected, setBonusElected] = useState(false);
  const [taxRegime, setTaxRegime] = useState<"obbba_2025" | "tcja_phase_down">(() =>
    defaultTaxRegimeForYear(new Date().getFullYear()),
  );
  const [livestockClass, setLivestockClass] = useState("none");
  const [headCount, setHeadCount] = useState("");
  const [assetAccount, setAssetAccount] = useState("1500");
  const [assetAccountTouched, setAssetAccountTouched] = useState(false);
  const [fundingAccount, setFundingAccount] = useState("1100");
  const [enterpriseTag, setEnterpriseTag] = useState("");
  const [serialOrVin, setSerialOrVin] = useState("");
  const [submitting, setSubmitting] = useState(false);

  useEffect(() => {
    if (!open) return;
    const today = todayIsoDate();
    setAssetId(`FA-${today.replace(/-/g, "")}-${Math.floor(10 + Math.random() * 89)}`);
    setAssetAccountTouched(false);
    setDbPctTouched(false);
    setAssetAccount(resolveDefaultAssetAccount(category));
    setDecliningBalancePct(defaultDecliningBalancePct(method, inServiceDate, isAgFarm));
    const yr = Number(inServiceDate.slice(0, 4));
    if (Number.isFinite(yr) && yr >= 1900) {
      setTaxRegime(defaultTaxRegimeForYear(yr));
    }
  }, [open, isAgFarm]);

  useEffect(() => {
    if (!open || assetAccountTouched) return;
    setAssetAccount(resolveDefaultAssetAccount(category));
  }, [category, liveFixedAssetAccounts, open, assetAccountTouched]);

  // IRC §168(d)(3) Mid-Quarter Q4 > 40% advisory check
  const mqAdvisory = useMemo(() => {
    const year = inServiceDate.slice(0, 4);
    const month = Number(inServiceDate.slice(5, 7));
    const isRealProp = method === "macrs27_5" || method === "macrs39";
    if (!year || isRealProp) return null;

    let totalYear = parseDecimal(costBasis);
    let q4Year = month >= 10 ? parseDecimal(costBasis) : 0;
    for (const a of existingAssets) {
      if (!a.inServiceDate.startsWith(year)) continue;
      const cls = a.macrsClass.toLowerCase();
      if (cls.includes("27.5") || cls.includes("27_5") || cls.includes("39")) continue;
      const basis = parseDecimal(a.costBasis);
      totalYear += basis;
      const m = Number(a.inServiceDate.slice(5, 7));
      if (m >= 10) q4Year += basis;
    }
    if (totalYear <= 0) return null;
    const q4Ratio = (q4Year / totalYear) * 100;
    return {
      q4Ratio,
      triggered: q4Ratio > 40,
    };
  }, [inServiceDate, costBasis, method, existingAssets]);

  const is15Or20Yr = method === "macrs15" || method === "macrs20";
  const supportsDecliningBalanceRate =
    method === "macrs3" ||
    method === "macrs5" ||
    method === "macrs7" ||
    method === "macrs10" ||
    is15Or20Yr;

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    const basisNum = livestockClass === "raised_breeding" ? 0 : parseDecimal(costBasis);
    const sec179Num = parseDecimal(sec179Election);
    const methodLabel = MACRS_OPTIONS.find((o) => o.value === method)?.label ?? method;
    const payload: Record<string, unknown> = {
      asset_id: assetId.trim(),
      name: name.trim(),
      category,
      in_service_date: inServiceDate,
      cost_basis: basisNum.toFixed(2),
      salvage_value: parseDecimal(salvageValue).toFixed(2),
      method,
      ...(supportsDecliningBalanceRate
        ? { declining_balance_pct: is15Or20Yr ? 150 : decliningBalancePct }
        : {}),
      ...(sec179Num > 0 ? { section_179_election: sec179Num.toFixed(2) } : {}),
      bonus_depreciation_elected: bonusElected,
      ...(bonusElected || sec179Num > 0 ? { tax_regime: taxRegime } : {}),
      livestock_class: livestockClass,
      ...(headCount.trim() ? { head_count: Math.max(1, Number(headCount) || 1) } : {}),
      asset_account: assetAccount.trim() || resolveDefaultAssetAccount(category),
      ...(fundingAccount.trim() && basisNum > 0
        ? { funding_account: fundingAccount.trim() }
        : {}),
      ...(enterpriseTag.trim() ? { enterprise_tag: enterpriseTag.trim() } : {}),
      ...(serialOrVin.trim() ? { serial_or_vin: serialOrVin.trim() } : {}),
    };

    if (!isLiveServerConnected) {
      pushToast({ tone: "info", title: "Not saved", detail: "Bomcad isn't connected to your company." });
      onClose();
      return;
    }

    setSubmitting(true);
    try {
      await bomcadApi.booksOp(activeTenant, "books.assets.register", payload);
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["books-assets", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["statements", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["overview", activeTenant] }),
      ]);
      pushToast({
        tone: "ok",
        title: `Registered ${name.trim() || "the asset"}`,
        detail: `Basis ${formatMoney(basisNum)} (${methodLabel}).`,
      });
      onClose();
    } catch (err) {
      reportApiError(`Register ${name.trim() || "the asset"}`, err);
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <DrawerModal
      open={open}
      onClose={onClose}
      title="Register Fixed Asset / Breeding Livestock"
      subtitle="IRS Pub. 946 MACRS (3–39 yr), §168(d)(3) Mid-Quarter check, opt-in §168(k) Bonus & §179"
      width="lg"
      testId="register-asset-drawer"
      footer={
        <>
          <button type="button" className="btn" onClick={onClose}>
            Cancel
          </button>
          <button
            type="submit"
            form="register-asset-form"
            className="btn btn-primary"
            disabled={submitting}
            data-testid="submit-register-asset-btn"
          >
            <Scale size={13} />
            <span>{submitting ? "Registering…" : "Register Fixed Asset"}</span>
          </button>
        </>
      }
    >
      <form
        id="register-asset-form"
        onSubmit={(e) => void handleSubmit(e)}
        style={{ display: "flex", flexDirection: "column", gap: 10 }}
      >
        {mqAdvisory && mqAdvisory.triggered && (
          <div className="banner banner-warn">
            <AlertTriangle size={15} style={{ flexShrink: 0 }} />
            <div>
              <strong>IRC §168(d)(3) Mid-Quarter Convention Triggered:</strong> Q4 personal-property
              additions represent <strong>{mqAdvisory.q4Ratio.toFixed(1)}%</strong> (&gt; 40%) of{" "}
              {inServiceDate.slice(0, 4)} additions — MACRS tables A-2..A-5 apply automatically.
            </div>
          </div>
        )}

        <div className="form-grid">
          <div className="field">
            <label htmlFor="fa-name">Asset Description</label>
            <input
              id="fa-name"
              className="input"
              placeholder={
                isAgFarm
                  ? "e.g. John Deere 8R 340 Tractor / Angus Cow Herd"
                  : "e.g. Haas VF-2SS CNC Mill / Commercial Zero-Turn Mower"
              }
              value={name}
              onChange={(e) => setName(e.target.value)}
              required
            />
          </div>
          <div className="field">
            <label htmlFor="fa-date">Placed In Service Date</label>
            <input
              id="fa-date"
              type="date"
              className="input mono"
              value={inServiceDate}
              onChange={(e) => {
                const nextDate = e.target.value;
                setInServiceDate(nextDate);
                const yr = Number(nextDate.slice(0, 4));
                if (Number.isFinite(yr) && yr >= 1900) {
                  setTaxRegime(defaultTaxRegimeForYear(yr));
                  if (supportsDecliningBalanceRate && (!dbPctTouched || is15Or20Yr)) {
                    setDecliningBalancePct(defaultDecliningBalancePct(method, nextDate, isAgFarm));
                  }
                }
              }}
              required
            />
          </div>
          <div className="field">
            <label htmlFor="fa-cat">Asset Category</label>
            <select
              id="fa-cat"
              className="select"
              value={category}
              onChange={(e) => setCategory(e.target.value)}
            >
              <option value="equipment">Machinery & Equipment</option>
              <option value="vehicle">Truck / Trailer / Vehicle</option>
              <option value="livestock">Breeding / Market Livestock</option>
              <option value="building">Farm / Shop Building</option>
              <option value="land_improvement">Land Improvement / Fencing</option>
            </select>
          </div>
        </div>

        <div className={supportsDecliningBalanceRate ? "form-grid" : undefined}>
          <div className="field">
            <label htmlFor="fa-method">MACRS / Depreciation Method</label>
            <select
              id="fa-method"
              className="select"
              value={method}
              onChange={(e) => {
                const nextMethod = e.target.value;
                setMethod(nextMethod);
                setDbPctTouched(false);
                if (
                  nextMethod === "macrs3" ||
                  nextMethod === "macrs5" ||
                  nextMethod === "macrs7" ||
                  nextMethod === "macrs10" ||
                  nextMethod === "macrs15" ||
                  nextMethod === "macrs20"
                ) {
                  setDecliningBalancePct(
                    defaultDecliningBalancePct(nextMethod, inServiceDate, isAgFarm),
                  );
                }
              }}
            >
              {MACRS_OPTIONS.map((opt) => (
                <option key={opt.value} value={opt.value}>
                  {opt.label}
                </option>
              ))}
            </select>
          </div>
          {supportsDecliningBalanceRate && (
            <div className="field">
              <label htmlFor="fa-db-pct">Declining Balance Convention (IRS Pub. 225 / 946)</label>
              <select
                id="fa-db-pct"
                className="select"
                value={is15Or20Yr ? 150 : decliningBalancePct}
                onChange={(e) => {
                  setDbPctTouched(true);
                  setDecliningBalancePct(Number(e.target.value) === 150 ? 150 : 200);
                }}
                data-testid="asset-declining-balance-select"
              >
                <option value={200} disabled={is15Or20Yr}>
                  200% DB — Post-2017 3/5/7/10-Yr Farm Machinery &amp; Business GDS (Pub. 225 / 946)
                </option>
                <option value={150}>
                  150% DB — 15/20-Yr Property or Optional Election (Pub. 225)
                </option>
              </select>
            </div>
          )}
        </div>

        <div className="form-grid">
          <div className="field">
            <label htmlFor="fa-basis">Tax Cost Basis ($)</label>
            <input
              id="fa-basis"
              className="input mono num"
              disabled={livestockClass === "raised_breeding"}
              value={livestockClass === "raised_breeding" ? "0.00" : costBasis}
              onChange={(e) => setCostBasis(e.target.value)}
              required
            />
          </div>
          <div className="field">
            <label htmlFor="fa-salvage">Salvage Value ($)</label>
            <input
              id="fa-salvage"
              className="input mono num"
              value={salvageValue}
              onChange={(e) => setSalvageValue(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="fa-179">§179 Immediate Expense ($)</label>
            <input
              id="fa-179"
              className="input mono num"
              value={sec179Election}
              onChange={(e) => setSec179Election(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="fa-vin">Serial # / VIN</label>
            <input
              id="fa-vin"
              className="input mono"
              value={serialOrVin}
              onChange={(e) => setSerialOrVin(e.target.value)}
            />
          </div>
        </div>

        <label
          style={{
            display: "flex",
            alignItems: "center",
            gap: 8,
            padding: "7px 10px",
            borderRadius: "var(--radius-sm)",
            border: "1px solid var(--border-hairline)",
          }}
        >
          <input
            type="checkbox"
            checked={bonusElected}
            onChange={(e) => setBonusElected(e.target.checked)}
          />
          <span>
            Opt-in to <strong>IRC §168(k) Bonus Depreciation</strong> (phased statutory rate for
            in-service year; off by default)
          </span>
        </label>

        {(bonusElected || parseDecimal(sec179Election) > 0) && (
          <div className="field">
            <label htmlFor="fa-tax-regime">Depreciation Tax Regime</label>
            <select
              id="fa-tax-regime"
              className="select"
              value={taxRegime}
              onChange={(e) =>
                setTaxRegime(e.target.value === "tcja_phase_down" ? "tcja_phase_down" : "obbba_2025")
              }
              data-testid="asset-tax-regime-select"
            >
              <option value="obbba_2025">OBBBA 2025 (100% Bonus)</option>
              <option value="tcja_phase_down">TCJA Phase-Down</option>
            </select>
          </div>
        )}

        {(isAgFarm || category === "livestock") && (
          <div className="form-grid">
            <div className="field">
              <label htmlFor="fa-livestock">Livestock Tax Class</label>
              <select
                id="fa-livestock"
                className="select"
                value={livestockClass}
                onChange={(e) => {
                  const val = e.target.value;
                  setLivestockClass(val);
                  if (val === "raised_breeding") setCostBasis("0.00");
                  if (val === "purchased_breeding") {
                    setMethod("macrs5");
                    setDbPctTouched(false);
                    setDecliningBalancePct(
                      defaultDecliningBalancePct("macrs5", inServiceDate, isAgFarm),
                    );
                  }
                }}
              >
                <option value="none">Not Livestock</option>
                <option value="raised_breeding">
                  Raised Breeding ($0 basis, Form 4797 Part I §1231)
                </option>
                <option value="purchased_breeding">
                  Purchased Breeding (MACRS 5-yr, Form 4797 Part III §1245)
                </option>
                <option value="feeder_resale">Feeder / Market Resale (Schedule F Line 1)</option>
              </select>
            </div>
            <div className="field">
              <label htmlFor="fa-head-count">Herd Head Count (Optional)</label>
              <input
                id="fa-head-count"
                type="number"
                min={1}
                className="input mono num"
                placeholder="e.g. 45"
                value={headCount}
                onChange={(e) => setHeadCount(e.target.value)}
              />
            </div>
          </div>
        )}

        <div className="form-grid">
          <div className="field">
            <label htmlFor="fa-gl">Fixed Asset GL Account</label>
            <input
              id="fa-gl"
              list="register-asset-gl-options"
              className="input mono"
              value={assetAccount}
              onChange={(e) => {
                setAssetAccountTouched(true);
                setAssetAccount(e.target.value);
              }}
            />
            <datalist id="register-asset-gl-options">
              {liveFixedAssetAccounts.map((a) => (
                <option key={a.code} value={a.code}>
                  {a.code} — {a.name}
                </option>
              ))}
            </datalist>
          </div>
          <div className="field">
            <label htmlFor="fa-funding">Funding Account (Optional GL Entry)</label>
            <select
              id="fa-funding"
              className="select mono"
              value={fundingAccount}
              onChange={(e) => setFundingAccount(e.target.value)}
            >
              {fundingAccountOptions.map((opt) => (
                <option key={opt.code} value={opt.code}>
                  {opt.label}
                </option>
              ))}
              <option value="">Register Only (Already Booked in GL)</option>
            </select>
          </div>
          <div className="field">
            <label htmlFor="fa-ent">Enterprise / Division Tag</label>
            <input
              id="fa-ent"
              className="input"
              placeholder="e.g. cattle-herd / corn-2026"
              value={enterpriseTag}
              onChange={(e) => setEnterpriseTag(e.target.value)}
            />
          </div>
        </div>
      </form>
    </DrawerModal>
  );
}

export interface RunDepreciationModalProps {
  open: boolean;
  onClose: () => void;
}

interface DepreciationRun {
  posting_date: string;
  idempotent_replay: boolean;
  total_depreciation: string;
  section_179_carryforward: string;
  total_bonus_depreciation: string;
  mid_quarter_triggered: boolean;
  lines: Array<{ asset_id: string; asset_name: string; total_depreciation: string }>;
}

export function RunDepreciationModal({ open, onClose }: RunDepreciationModalProps) {
  const { activeTenant, liveAuthenticated, pushToast } = useAppState();
  const queryClient = useQueryClient();
  const currentYear = new Date().getFullYear();
  const [taxYear, setTaxYear] = useState(String(currentYear));
  const [postingDate, setPostingDate] = useState(() => `${currentYear}-12-31`);
  const [taxRegime, setTaxRegime] = useState<"obbba_2025" | "tcja_phase_down">(() =>
    defaultTaxRegimeForYear(currentYear),
  );
  const [businessIncomeLimit, setBusinessIncomeLimit] = useState("");
  const [submitting, setSubmitting] = useState(false);
  const [postError, setPostError] = useState("");
  const valid = /^\d{4}$/.test(taxYear) && Number(taxYear) >= 1900 && !!postingDate &&
    (!businessIncomeLimit || Number(businessIncomeLimit) >= 0);
  const params = {
    run_id: `DEPR-${taxYear}-ANNUAL`,
    tax_year: Number(taxYear),
    posting_date: postingDate,
    tax_regime: taxRegime,
    ...(businessIncomeLimit ? { business_income_limit: businessIncomeLimit } : {}),
  };
  const preview = useQuery({
    queryKey: ["books-assets", activeTenant, "preview", params],
    queryFn: () => bomcadApi.booksOp<DepreciationRun>(activeTenant, "books.assets.preview_depreciation", params),
    enabled: open && liveAuthenticated && valid,
    staleTime: 0,
    retry: false,
  });
  const run = valid && liveAuthenticated && !preview.isFetching && !preview.isError ? preview.data : undefined;
  const canPost = run && !run.idempotent_replay && run.lines.length > 0 && !submitting;

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!canPost) return;
    setSubmitting(true);
    setPostError("");
    try {
      const saved = await bomcadApi.booksOp<DepreciationRun>(activeTenant, "books.assets.depreciate", {
        ...params, reviewed: run,
      });
      rememberAnnualPosting(activeTenant, saved.posting_date);
      onClose();
      await Promise.all(["books-assets", "statements", "schedule-f", "overview", "journal"].map(
        (root) => queryClient.invalidateQueries({ queryKey: [root, activeTenant] }),
      ));
      const carryforward = parseDecimal(saved.section_179_carryforward);
      pushToast({
        tone: "ok",
        title: `${saved.idempotent_replay ? "Already posted" : "Posted"} ${formatMoney(saved.total_depreciation)} for ${formatShortDate(saved.posting_date, true)}`,
        detail: carryforward > 0 ? `${formatMoney(carryforward)} of Section 179 carries forward` : undefined,
      });
    } catch (err) {
      setPostError(formatApiError(err).message);
      void preview.refetch();
    } finally {
      setSubmitting(false);
    }
  };

  function close() {
    setPostError("");
    onClose();
  }

  return (
    <DrawerModal
      open={open}
      onClose={close}
      title="Annual depreciation"
      width="sm"
      testId="run-depreciation-drawer"
      footer={
        <>
          <button type="button" className="btn" onClick={close}>
            {run?.idempotent_replay ? "Close" : "Cancel"}
          </button>
          {!run?.idempotent_replay && (
            <button type="submit" form="run-depr-form" className="btn btn-primary" disabled={!canPost}>
              {submitting ? "Posting…" : canPost ? `Post ${formatMoney(run.total_depreciation)}` : "Post depreciation"}
            </button>
          )}
        </>
      }
    >
      <form
        id="run-depr-form"
        onSubmit={handleSubmit}
        onChange={() => setPostError("")}
        style={{ display: "flex", flexDirection: "column", gap: 14 }}
      >
        <div className="form-grid">
          <div className="field">
            <label htmlFor="depr-year">Tax year</label>
            <input
              id="depr-year"
              type="number"
              min="1900"
              max="9999"
              className="input mono"
              value={taxYear}
              disabled={submitting}
              onChange={(e) => {
                const year = e.target.value;
                setTaxYear(year);
                setPostingDate(year.length === 4 ? `${year}-12-31` : "");
                setTaxRegime(defaultTaxRegimeForYear(Number(year)));
              }}
              required
            />
          </div>
          {!run?.idempotent_replay && (
            <div className="field">
              <label htmlFor="depr-date">Posting date</label>
              <input
                id="depr-date"
                type="date"
                className="input mono"
                value={postingDate}
                disabled={submitting}
                onChange={(e) => setPostingDate(e.target.value)}
                required
              />
            </div>
          )}
        </div>
        {!run?.idempotent_replay && (
          <>
            <div className="field">
              <label htmlFor="depr-tax-regime">Bonus depreciation and Section 179 rules</label>
              <select
                id="depr-tax-regime"
                className="select"
                value={taxRegime}
                disabled={submitting}
                onChange={(e) => setTaxRegime(e.target.value === "tcja_phase_down" ? "tcja_phase_down" : "obbba_2025")}
                data-testid="depr-tax-regime-select"
              >
                <option value="obbba_2025">OBBBA 2025</option>
                <option value="tcja_phase_down">TCJA phase-down</option>
              </select>
            </div>
            <div className="field">
              <label htmlFor="depr-sec179-limit">Section 179 business income limit ($)</label>
              <input
                id="depr-sec179-limit"
                type="number"
                step="0.01"
                min="0"
                className="input mono num"
                placeholder="Optional"
                value={businessIncomeLimit}
                disabled={submitting}
                onChange={(e) => setBusinessIncomeLimit(e.target.value)}
                data-testid="depr-sec179-limit-input"
              />
            </div>
          </>
        )}
        <div aria-live="polite">
          {!liveAuthenticated ? <p>Connect to your company to review depreciation.</p>
            : !valid ? <p>Check the year, date and income limit.</p>
            : preview.isError ? (
              <LoadErrorBanner what="depreciation" error={preview.error} onRetry={() => void preview.refetch()} />
            ) : !run ? <p className="cell-muted">Calculating depreciation…</p>
            : !run.lines.length ? <p>No assets have depreciation to post for {taxYear}.</p>
            : (
              <>
                {!run.idempotent_replay && run.posting_date > todayIsoDate() && (
                  <div className="banner banner-warn">
                    The posting date is after today. Reports through {formatShortDate(todayIsoDate())} will exclude this entry.
                  </div>
                )}
                <table className="data-table">
                  <thead><tr><th>Asset</th><th className="align-right num">Depreciation</th></tr></thead>
                  <tbody>
                    {run.lines.map((line) => (
                      <tr key={line.asset_id}>
                        <td style={{ whiteSpace: "normal", overflowWrap: "anywhere" }}>{line.asset_name}</td>
                        <td className="align-right num">{formatMoney(line.total_depreciation)}</td>
                      </tr>
                    ))}
                    <tr className="stmt-grand-row">
                      <td style={{ whiteSpace: "normal" }}>{run.idempotent_replay ? "Posted" : "To post"} {formatShortDate(run.posting_date, true)}</td>
                      <td className="align-right num">{formatMoney(run.total_depreciation)}</td>
                    </tr>
                    {parseDecimal(run.section_179_carryforward) > 0 && (
                      <tr><td style={{ whiteSpace: "normal" }}>Section 179 carryforward</td><td className="align-right num">{formatMoney(run.section_179_carryforward)}</td></tr>
                    )}
                  </tbody>
                </table>
                <p className="cell-muted">
                  {run.mid_quarter_triggered && "Mid-quarter convention. "}
                  {parseDecimal(run.total_bonus_depreciation) > 0
                    ? `The total includes ${formatMoney(run.total_bonus_depreciation)} in bonus depreciation.`
                    : "No bonus depreciation is included."}
                </p>
              </>
            )}
        </div>
        {postError && <div className="banner banner-error" role="alert">{postError}</div>}
      </form>
    </DrawerModal>
  );
}

export interface DisposeAssetModalProps {
  open: boolean;
  onClose: () => void;
  asset: { id: string; name: string; costBasis: string; netBookValue: string } | null;
}

export function DisposeAssetModal({ open, onClose, asset }: DisposeAssetModalProps) {
  const { activeTenant, isLiveServerConnected, pushToast, reportApiError } = useAppState();
  const queryClient = useQueryClient();

  const [disposalId, setDisposalId] = useState("");
  const [disposalDate, setDisposalDate] = useState(todayIsoDate);
  const [saleProceeds, setSaleProceeds] = useState("0.00");
  const [disposalCosts, setDisposalCosts] = useState("0.00");
  const [proceedsAccount, setProceedsAccount] = useState("1100");
  const [headCountDisposed, setHeadCountDisposed] = useState("");
  const [isCattleOrHorse, setIsCattleOrHorse] = useState(true);
  const [autoDisposalDepr, setAutoDisposalDepr] = useState(true);
  const [notes, setNotes] = useState("");
  const [submitting, setSubmitting] = useState(false);

  useEffect(() => {
    if (!open || !asset) return;
    setDisposalId(`DISP-${asset.id}-${todayIsoDate().replace(/-/g, "")}`);
    setDisposalDate(todayIsoDate());
    setSaleProceeds(parseDecimal(asset.netBookValue).toFixed(2));
    setDisposalCosts("0.00");
    setHeadCountDisposed("");
  }, [open, asset]);

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!asset) return;

    const payload: Record<string, unknown> = {
      disposal_id: disposalId.trim(),
      asset_id: asset.id,
      disposal_date: disposalDate,
      sale_proceeds: parseDecimal(saleProceeds).toFixed(2),
      disposal_costs: parseDecimal(disposalCosts).toFixed(2),
      proceeds_account: proceedsAccount,
      post_to_ledger: true,
      is_cattle_or_horse: isCattleOrHorse,
      auto_post_disposal_year_depreciation: autoDisposalDepr,
      ...(headCountDisposed.trim()
        ? { culled_head_count: Math.max(1, Number(headCountDisposed) || 1) }
        : {}),
      notes: notes.trim(),
    };

    if (!isLiveServerConnected) {
      pushToast({ tone: "info", title: "Not saved", detail: "Bomcad isn't connected to your company." });
      onClose();
      return;
    }

    setSubmitting(true);
    try {
      const res = await bomcadApi.booksOp<Record<string, unknown>>(
        activeTenant,
        "books.assets.dispose",
        payload,
      );
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["books-assets", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["statements", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["overview", activeTenant] }),
      ]);
      pushToast({
        tone: "ok",
        title: `Form 4797 Disposal Posted (${String(res.form_4797_part ?? "Disposed")})`,
        detail: `§1231 Gain/Loss ${formatMoney(String(res.section_1231_gain_loss ?? "0"))} · §1245 Recapture ${formatMoney(String(res.section_1245_recapture ?? "0"))}.`,
      });
      onClose();
    } catch (err) {
      reportApiError(`Dispose of ${asset.name}`, err);
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <DrawerModal
      open={open && Boolean(asset)}
      onClose={onClose}
      title="Dispose / Cull Fixed Asset (Form 4797)"
      subtitle={
        asset
          ? `${asset.name} · NBV ${formatMoney(asset.netBookValue)}`
          : undefined
      }
      width="md"
      testId="dispose-asset-drawer"
      footer={
        <>
          <button type="button" className="btn" onClick={onClose}>
            Cancel
          </button>
          <button
            type="submit"
            form="dispose-asset-form"
            className="btn btn-primary"
            disabled={submitting}
          >
            {submitting ? "Posting Form 4797…" : "Post Form 4797 Disposal"}
          </button>
        </>
      }
    >
      <form
        id="dispose-asset-form"
        onSubmit={(e) => void handleSubmit(e)}
        style={{ display: "flex", flexDirection: "column", gap: 10 }}
      >
        <div className="form-grid">
          <div className="field">
            <label htmlFor="disp-date">Sale / Trade-In Date</label>
            <input
              id="disp-date"
              type="date"
              className="input mono"
              value={disposalDate}
              onChange={(e) => setDisposalDate(e.target.value)}
              required
            />
          </div>
          <div className="field">
            <label htmlFor="disp-proceeds">Sale / Trade-In Proceeds ($)</label>
            <input
              id="disp-proceeds"
              className="input mono num"
              value={saleProceeds}
              onChange={(e) => setSaleProceeds(e.target.value)}
              required
            />
          </div>
          <div className="field">
            <label htmlFor="disp-costs">Sale Commission / Hauling ($)</label>
            <input
              id="disp-costs"
              className="input mono num"
              value={disposalCosts}
              onChange={(e) => setDisposalCosts(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="disp-acct">Proceeds GL Account</label>
            <select
              id="disp-acct"
              className="select mono"
              value={proceedsAccount}
              onChange={(e) => setProceedsAccount(e.target.value)}
            >
              <option value="1100">1100 — Cash Deposited to Checking</option>
              <option value="1500">1500 — Trade-In Credit Toward Replacement</option>
            </select>
          </div>
          <div className="field">
            <label htmlFor="disp-head">Partial Herd Cull Head Count (Optional)</label>
            <input
              id="disp-head"
              type="number"
              min={1}
              className="input mono num"
              placeholder="Leave blank for full disposal"
              value={headCountDisposed}
              onChange={(e) => setHeadCountDisposed(e.target.value)}
            />
          </div>
        </div>
        <label style={{ display: "flex", alignItems: "center", gap: 6 }}>
          <input
            type="checkbox"
            checked={autoDisposalDepr}
            onChange={(e) => setAutoDisposalDepr(e.target.checked)}
          />
          <span>Auto-post disposal-year MACRS depreciation if not yet run</span>
        </label>
        <label style={{ display: "flex", alignItems: "center", gap: 6 }}>
          <input
            type="checkbox"
            checked={isCattleOrHorse}
            onChange={(e) => setIsCattleOrHorse(e.target.checked)}
          />
          <span>Breeding cattle/horse 24-month §1231 holding rule (when applicable)</span>
        </label>
        <div className="field">
          <label htmlFor="disp-notes">Disposition Notes</label>
          <input
            id="disp-notes"
            className="input"
            placeholder="e.g. Culled 4 open cows at sale barn / Traded grain cart"
            value={notes}
            onChange={(e) => setNotes(e.target.value)}
          />
        </div>
      </form>
    </DrawerModal>
  );
}

const NON_LOAN_LIAB_ROLES = new Set(["payable", "tax_payable", "payroll_liability", "deferred_revenue", "credit_card", "receipt_clearing"]);
const LOAN_LIAB_ROLES = new Set(["loan_payable", "loan", "term_loan", "operating_loc"]);

const FALLBACK_LOAN_LIABILITY_ACCOUNTS = [
  { code: "2500", label: "2500 — Term / Equipment Loans Payable", role: "loan_payable" },
  { code: "2510", label: "2510 — Operating Line of Credit", role: "operating_loc" },
  { code: "2520", label: "2520 — Machinery & Equipment Term Loan", role: "loan_payable" },
  { code: "2530", label: "2530 — Farmland / Real Estate Mortgage Payable", role: "loan_payable" },
  { code: "2310", label: "2310 — Revolving Line of Credit", role: "operating_loc" },
];

const FALLBACK_LOAN_PROCEEDS_ACCOUNTS = [
  { code: "1100", label: "1100 — Checking (Deposit Proceeds)" },
  { code: "1110", label: "1110 — Savings / Reserve" },
  { code: "1500", label: "1500 — Machinery & Equipment" },
  { code: "1510", label: "1510 — Buildings & Structures" },
  { code: "1520", label: "1520 — Breeding Livestock / Other Fixed Assets" },
  { code: "1530", label: "1530 — Land / Real Estate" },
];

function isMortgageAccountOption(code: string, options: Array<{ code: string; label: string }>): boolean {
  return code.trim() === "2530" || Boolean(options.find((o) => o.code === code)?.label.toLowerCase().includes("mortgage"));
}

function buildLoanLiabilityOptions(accounts: LiveCoaAccount[]) {
  const live = accounts
    .filter((a) => LOAN_LIAB_ROLES.has(a.role) || (a.type === "liability" && a.code !== "2000" && !NON_LOAN_LIAB_ROLES.has(a.role)))
    .sort((a, b) => a.code.localeCompare(b.code))
    .map((a) => ({ code: a.code, label: `${a.code} — ${a.name}`, role: a.role }));
  if (live.length === 0) return FALLBACK_LOAN_LIABILITY_ACCOUNTS;
  if (!live.some((o) => o.role === "operating_loc" || o.code === "2310" || o.code === "2510")) {
    live.push({ code: "2310", label: "2310 — Operating Line of Credit", role: "operating_loc" });
  }
  return live;
}

function buildLoanProceedsOptions(accounts: LiveCoaAccount[]) {
  const live = accounts
    .filter(
      (a) =>
        a.role === "bank" ||
        a.role === "fixed_asset" ||
        (a.type === "asset" &&
          ((a.code.startsWith("11") && a.role !== "undeposited_funds" && a.role !== "receivable" && a.code !== "1120" && a.code !== "1150") ||
            ((a.code.startsWith("15") || a.code.startsWith("16")) && a.role !== "contra_asset"))),
    )
    .sort((a, b) => a.code.localeCompare(b.code))
    .map((a) => ({ code: a.code, label: `${a.code} — ${a.name}` }));
  return live.length > 0 ? live : FALLBACK_LOAN_PROCEEDS_ACCOUNTS;
}

export interface RegisterLoanModalProps {
  open: boolean;
  onClose: () => void;
}

export function RegisterLoanModal({ open, onClose }: RegisterLoanModalProps) {
  const { activeTenant, isLiveServerConnected, liveAuthenticated, pushToast, reportApiError } = useAppState();
  const queryClient = useQueryClient();
  const liveActiveAccounts = useLiveActiveAccounts(activeTenant, liveAuthenticated && open);
  const liabilityAccountOptions = useMemo(() => buildLoanLiabilityOptions(liveActiveAccounts), [liveActiveAccounts]);
  const proceedsAccountOptions = useMemo(() => buildLoanProceedsOptions(liveActiveAccounts), [liveActiveAccounts]);

  const resolveDefaultLiability = (kind: "term_loan" | "operating_loc"): string =>
    kind === "operating_loc"
      ? (liabilityAccountOptions.find((o) => o.role === "operating_loc")?.code ??
          liabilityAccountOptions.find((o) => o.code === "2510" || o.code === "2310")?.code ??
          liabilityAccountOptions[0]?.code ??
          "2310")
      : (liabilityAccountOptions.find((o) => o.code === "2500")?.code ??
          liabilityAccountOptions.find((o) => o.role !== "operating_loc")?.code ??
          liabilityAccountOptions[0]?.code ??
          "2500");

  const today = useMemo(() => todayIsoDate(), []);
  const [loanId, setLoanId] = useState(() => `LN-${today.replace(/-/g, "")}-01`);
  const [loanKind, setLoanKind] = useState<"term_loan" | "operating_loc">("term_loan");
  const [lenderName, setLenderName] = useState("");
  const [liabilityAccount, setLiabilityAccount] = useState("2500");
  const [liabilityAccountTouched, setLiabilityAccountTouched] = useState(false);
  const [originalPrincipal, setOriginalPrincipal] = useState("");
  const [creditLimit, setCreditLimit] = useState("");
  const [aprPercent, setAprPercent] = useState("");
  const [originationDate, setOriginationDate] = useState(today);
  const [maturityDate, setMaturityDate] = useState(() => `${Number(today.slice(0, 4)) + 5}${today.slice(4)}`);
  const [paymentFrequency, setPaymentFrequency] = useState("monthly");
  const [proceedsAccount, setProceedsAccount] = useState("");
  const [isMortgage, setIsMortgage] = useState(false);
  const [mortgageTouched, setMortgageTouched] = useState(false);
  const [notes, setNotes] = useState("");
  const [submitting, setSubmitting] = useState(false);

  useEffect(() => {
    if (!open) return;
    setLoanId(`LN-${todayIsoDate().replace(/-/g, "")}-${Date.now().toString().slice(-4)}`);
    setOriginalPrincipal("");
    setCreditLimit("");
    setAprPercent("");
    setProceedsAccount("");
    setLiabilityAccountTouched(false);
    setMortgageTouched(false);
    setNotes("");
  }, [open]);

  useEffect(() => {
    if (!open || liabilityAccountTouched) return;
    setLiabilityAccount(resolveDefaultLiability(loanKind));
  }, [open, loanKind, liabilityAccountOptions, liabilityAccountTouched]);

  useEffect(() => {
    if (!open || mortgageTouched) return;
    setIsMortgage(isMortgageAccountOption(liabilityAccount, liabilityAccountOptions));
  }, [open, liabilityAccount, liabilityAccountOptions, mortgageTouched]);

  useEffect(() => {
    if (open && proceedsAccount && !proceedsAccountOptions.some((o) => o.code === proceedsAccount)) {
      setProceedsAccount(proceedsAccountOptions[0]?.code ?? "");
    }
  }, [open, proceedsAccount, proceedsAccountOptions]);

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    const principalNum = parseDecimal(originalPrincipal);
    if (loanKind === "term_loan" && (!originalPrincipal.trim() || principalNum <= 0)) {
      pushToast({ tone: "warn", title: "Enter a starting principal amount", detail: "Provide a principal balance greater than $0.00 before registering." });
      return;
    }
    if (loanKind === "operating_loc" && originalPrincipal.trim() && principalNum < 0) {
      pushToast({ tone: "warn", title: "Starting principal cannot be negative" });
      return;
    }
    if (loanKind === "operating_loc" && (!creditLimit.trim() || parseDecimal(creditLimit) <= 0)) {
      pushToast({ tone: "warn", title: "Enter an LOC credit limit greater than $0.00" });
      return;
    }
    if (!aprPercent.trim() || parseDecimal(aprPercent) < 0) {
      pushToast({ tone: "warn", title: "Enter an APR percentage", detail: "Provide the loan interest rate (e.g. 6.75) before registering." });
      return;
    }
    const payload: Record<string, unknown> = {
      loan_id: loanId.trim(),
      loan_kind: loanKind,
      lender_name: lenderName.trim(),
      liability_account: liabilityAccount.trim(),
      original_principal: principalNum.toFixed(2),
      ...(loanKind === "operating_loc" ? { credit_limit: parseDecimal(creditLimit).toFixed(2) } : {}),
      apr_percent: parseDecimal(aprPercent).toFixed(3),
      origination_date: originationDate,
      maturity_date: maturityDate,
      payment_frequency: paymentFrequency,
      ...(proceedsAccount.trim() && principalNum > 0
        ? { proceeds_account: proceedsAccount.trim() }
        : {}),
      is_mortgage: isMortgage,
      notes: notes.trim(),
    };

    if (!isLiveServerConnected) {
      pushToast({ tone: "info", title: "Not saved", detail: "Bomcad isn't connected to your company." });
      onClose();
      return;
    }

    setSubmitting(true);
    try {
      await bomcadApi.booksOp(activeTenant, "books.loans.register", payload);
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["books-loans", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["books-accounts", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["statements", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["overview", activeTenant] }),
      ]);
      pushToast({
        tone: "ok",
        title: `Registered the ${lenderName.trim() || "new"} ${loanKind === "operating_loc" ? "operating line of credit" : "term loan"}`,
        detail: `GL ${liabilityAccount} · ${aprPercent}% APR.`,
      });
      onClose();
    } catch (err) {
      reportApiError(`Register the ${lenderName.trim() || "new"} loan`, err);
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <DrawerModal
      open={open}
      onClose={onClose}
      title="Add a loan"
      width="md"
      testId="register-loan-drawer"
      footer={
        <>
          <button type="button" className="btn" onClick={onClose}>
            Cancel
          </button>
          <button
            type="submit"
            form="register-loan-form"
            className="btn btn-primary"
            disabled={submitting}
            data-testid="submit-register-loan-btn"
          >
            <Landmark size={13} />
            <span>{submitting ? "Adding…" : "Add loan"}</span>
          </button>
        </>
      }
    >
      <form id="register-loan-form" onSubmit={(e) => void handleSubmit(e)} className="books-drawer-form">
        <div className="books-check-lead">
          <div className="field">
            <label htmlFor="ln-lender">Lender</label>
            <input id="ln-lender" className="input" placeholder="e.g. Farm Credit Services" value={lenderName} onChange={(e) => setLenderName(e.target.value)} required />
          </div>
          <div className="field">
            <label htmlFor="ln-kind">Kind</label>
            <select
              id="ln-kind"
              className="select"
              value={loanKind}
              onChange={(e) => {
                const next = e.target.value === "operating_loc" ? "operating_loc" : "term_loan";
                const nextLiab = resolveDefaultLiability(next);
                setLoanKind(next);
                setLiabilityAccount(nextLiab);
                setLiabilityAccountTouched(false);
                setMortgageTouched(false);
                setIsMortgage(isMortgageAccountOption(nextLiab, liabilityAccountOptions));
              }}
            >
              <option value="term_loan">Loan</option>
              <option value="operating_loc">Line of credit</option>
            </select>
          </div>
        </div>

        <div className="form-grid">
          <div className="field">
            <label htmlFor="ln-principal">{loanKind === "operating_loc" ? "Owed on it today" : "Amount borrowed"}</label>
            <input
              id="ln-principal"
              className="input num"
              inputMode="decimal"
              placeholder={loanKind === "operating_loc" ? "e.g. 0.00" : "e.g. 75000.00"}
              value={originalPrincipal}
              onChange={(e) => setOriginalPrincipal(e.target.value)}
              required={loanKind === "term_loan"}
              data-testid="register-loan-principal-input"
            />
          </div>
          {loanKind === "operating_loc" && (
            <div className="field">
              <label htmlFor="ln-limit">Credit limit</label>
              <input id="ln-limit" className="input num" inputMode="decimal" placeholder="e.g. 250000.00" value={creditLimit} onChange={(e) => setCreditLimit(e.target.value)} required data-testid="register-loan-limit-input" />
            </div>
          )}
          <div className="field">
            <label htmlFor="ln-apr">Interest rate (APR %)</label>
            <input
              id="ln-apr"
              className="input num"
              inputMode="decimal"
              placeholder="e.g. 6.75"
              value={aprPercent}
              onChange={(e) => setAprPercent(e.target.value)}
              required
              data-testid="register-loan-apr-input"
            />
          </div>
        </div>

        <div className="form-grid">
          <div className="field">
            <label htmlFor="ln-freq">Payments</label>
            <select id="ln-freq" className="select" value={paymentFrequency} onChange={(e) => setPaymentFrequency(e.target.value)}>
              <option value="monthly">Monthly</option>
              <option value="quarterly">Quarterly</option>
              <option value="semi_annual">Twice a year</option>
              <option value="annual">Yearly</option>
            </select>
          </div>
          <div className="field">
            <label htmlFor="ln-orig">Starts</label>
            <input id="ln-orig" type="date" className="input" value={originationDate} onChange={(e) => setOriginationDate(e.target.value)} required />
          </div>
          <div className="field">
            <label htmlFor="ln-mat">Ends</label>
            <input id="ln-mat" type="date" className="input" value={maturityDate} onChange={(e) => setMaturityDate(e.target.value)} required />
          </div>
        </div>

        <div className="field">
          <label htmlFor="ln-gl">Loan account</label>
          <select
            id="ln-gl"
            className="select"
            value={liabilityAccount}
            onChange={(e) => {
              const nextCode = e.target.value;
              setLiabilityAccount(nextCode);
              setLiabilityAccountTouched(true);
              setMortgageTouched(false);
              setIsMortgage(isMortgageAccountOption(nextCode, liabilityAccountOptions));
            }}
          >
            {liabilityAccountOptions.map((opt) => (
              <option key={opt.code} value={opt.code}>{opt.label}</option>
            ))}
          </select>
        </div>

        <div className="field">
          <label htmlFor="ln-proc">Where the money went</label>
          <select id="ln-proc" className="select" data-testid="register-loan-proceeds-select" value={proceedsAccount} onChange={(e) => setProceedsAccount(e.target.value)}>
            <option value="">Nowhere new — an existing loan, or already in the checkbook</option>
            {proceedsAccountOptions.map((opt) => (
              <option key={opt.code} value={opt.code}>Deposited in {opt.label}</option>
            ))}
          </select>
          <span className="cell-muted">Choose a bank account only when the loan money is arriving now and isn't recorded yet.</span>
        </div>

        <label className="books-check-line">
          <input
            id="ln-mortgage"
            type="checkbox"
            data-testid="register-loan-mortgage-checkbox"
            checked={isMortgage}
            onChange={(e) => {
              setIsMortgage(e.target.checked);
              setMortgageTouched(true);
            }}
          />
          <span>A farm or real estate mortgage, reported on Form 1098</span>
        </label>

        <div className="field">
          <label htmlFor="ln-notes">What it's for</label>
          <input id="ln-notes" className="input" data-testid="register-loan-notes-input" placeholder="e.g. Tractor and sprayer, 60 months" value={notes} onChange={(e) => setNotes(e.target.value)} />
        </div>
      </form>
    </DrawerModal>
  );
}

export interface LoanActivityModalProps {
  open: boolean;
  onClose: () => void;
  loan: {
    id: string;
    lender: string;
    kind: string;
    principalRemaining: string;
    monthlyPayment: string;
  } | null;
}

export function LoanActivityModal({ open, onClose, loan }: LoanActivityModalProps) {
  const { activeTenant, isLiveServerConnected, liveAuthenticated, pushToast, reportApiError } =
    useAppState();
  const queryClient = useQueryClient();
  const liveAuthed = liveAuthenticated;

  const [tab, setTab] = useState<"pay" | "draw" | "amortization">("pay");
  const [date, setDate] = useState(todayIsoDate);
  const [totalPayment, setTotalPayment] = useState("0.00");
  const [principalOverride, setPrincipalOverride] = useState("");
  const [interestOverride, setInterestOverride] = useState("");
  const [useActual365, setUseActual365] = useState(false);
  const [drawAmount, setDrawAmount] = useState("");
  const [bankAccount, setBankAccount] = useState("1100");
  const [memo, setMemo] = useState("");
  const [submitting, setSubmitting] = useState(false);

  useEffect(() => {
    if (!open || !loan) return;
    setTab("pay");
    setDate(todayIsoDate());
    setTotalPayment(parseDecimal(loan.monthlyPayment).toFixed(2));
    setPrincipalOverride("");
    setInterestOverride("");
    setUseActual365(loan.kind.toLowerCase().includes("credit"));
    setMemo("");
  }, [open, loan]);

  const amortQuery = useQuery({
    queryKey: ["books-loan-amortization", activeTenant, loan?.id],
    queryFn: () =>
      bomcadApi.booksOp<Record<string, unknown>>(activeTenant, "books.loans.amortization", {
        loan_id: loan?.id,
      }),
    enabled: liveAuthed && open && tab === "amortization" && Boolean(loan?.id),
    retry: false,
  });

  const amortRows = useMemo(() => {
    const raw = amortQuery.data;
    if (!raw || !Array.isArray(raw.schedule)) return [];
    return raw.schedule as Array<Record<string, unknown>>;
  }, [amortQuery.data]);

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!loan || tab === "amortization") return;

    if (!isLiveServerConnected) {
      pushToast({ tone: "info", title: "Not saved", detail: "Bomcad isn't connected to your company." });
      onClose();
      return;
    }

    setSubmitting(true);
    try {
      if (tab === "pay") {
        const hasPrincipalOverride = principalOverride.trim().length > 0;
        const hasInterestOverride = interestOverride.trim().length > 0;
        const payPayload: Record<string, unknown> = {
          payment_id: `LPMT-${loan.id}-${Date.now().toString().slice(-5)}`,
          loan_id: loan.id,
          date,
          pay_from_account: bankAccount,
          use_actual_365_interest: useActual365,
          memo: memo.trim(),
          ...(hasPrincipalOverride
            ? { principal_amount: parseDecimal(principalOverride).toFixed(2) }
            : {}),
          ...(hasInterestOverride
            ? { interest_amount: parseDecimal(interestOverride).toFixed(2) }
            : {}),
          ...(!hasPrincipalOverride || !hasInterestOverride
            ? { total_payment: parseDecimal(totalPayment).toFixed(2) }
            : {}),
        };
        try {
          await bomcadApi.booksOp(activeTenant, "books.loans.payment", payPayload);
        } catch (primaryErr) {
          const is404 =
            primaryErr instanceof Error &&
            "status" in primaryErr &&
            (primaryErr as { status?: number }).status === 404;
          if (!is404) throw primaryErr;
          await bomcadApi.booksOp(activeTenant, "books.loans.pay", payPayload);
        }
        pushToast({
          tone: "ok",
          title: `Posted the ${loan.lender} loan payment`,
          detail: "Split principal and interest against your bank account.",
        });
      } else {
        await bomcadApi.booksOp(activeTenant, "books.loans.draw", {
          draw_id: `DRAW-${loan.id}-${Date.now().toString().slice(-5)}`,
          loan_id: loan.id,
          date,
          amount: parseDecimal(drawAmount).toFixed(2),
          deposit_account: bankAccount,
          memo: memo.trim(),
        });
        pushToast({
          tone: "ok",
          title: `Posted the ${loan.lender} line of credit draw (${formatMoney(drawAmount)})`,
          detail: "Recorded as financing activity (excluded from Cash P&L revenue).",
        });
      }
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["books-loans", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["books-loan-payments", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["books-loan-draws", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["books-loan-amortization", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["finance-journal", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["statements", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["schedule-f", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["overview", activeTenant] }),
      ]);
      onClose();
    } catch (err) {
      reportApiError(tab === "pay" ? `Pay loan ${loan.id}` : `Draw LOC ${loan.id}`, err);
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <DrawerModal
      open={open && Boolean(loan)}
      onClose={onClose}
      title="Loan & LOC Activity"
      subtitle={
        loan
          ? `${loan.lender} · Principal ${formatMoney(loan.principalRemaining)}`
          : undefined
      }
      width="lg"
      testId="loan-activity-drawer"
      footer={
        tab === "amortization" ? (
          <button type="button" className="btn btn-primary" onClick={onClose}>
            Done
          </button>
        ) : (
          <>
            <button type="button" className="btn" onClick={onClose}>
              Cancel
            </button>
            <button
              type="submit"
              form="loan-activity-form"
              className="btn btn-primary"
              disabled={submitting}
            >
              {submitting
                ? "Posting…"
                : tab === "pay"
                  ? "Post Loan Payment (P + I)"
                  : `Post LOC Draw (${formatMoney(drawAmount)})`}
            </button>
          </>
        )
      }
    >
      <div className="subtabs" style={{ marginBottom: 12 }}>
        <button
          type="button"
          className={`subtab${tab === "pay" ? " active" : ""}`}
          onClick={() => setTab("pay")}
        >
          Record Payment (P + I)
        </button>
        <button
          type="button"
          className={`subtab${tab === "draw" ? " active" : ""}`}
          onClick={() => setTab("draw")}
        >
          Record LOC Draw
        </button>
        <button
          type="button"
          className={`subtab${tab === "amortization" ? " active" : ""}`}
          onClick={() => setTab("amortization")}
        >
          Amortization Schedule
        </button>
      </div>

      {tab === "amortization" ? (
        <div className="table-wrap">
          <table className="data-table">
            <thead>
              <tr>
                <th>#</th>
                <th>Due Date</th>
                <th className="align-right">Payment</th>
                <th className="align-right">Principal</th>
                <th className="align-right">Interest</th>
                <th className="align-right">Ending Bal</th>
              </tr>
            </thead>
            <tbody>
              {amortRows.length === 0 ? (
                <tr>
                  <td colSpan={6} style={{ textAlign: "center", color: "var(--text-muted)", padding: 14 }}>
                    {amortQuery.isLoading
                      ? "Computing level-payment amortization schedule…"
                      : "Connect to your workspace to view the full amortization schedule."}
                  </td>
                </tr>
              ) : (
                amortRows.slice(0, 60).map((row) => (
                  <tr key={String(row.period_number)}>
                    <td className="mono">{String(row.period_number)}</td>
                    <td className="mono">{String(row.due_date ?? "")}</td>
                    <td className="align-right money">{formatMoney(String(row.scheduled_payment ?? "0"))}</td>
                    <td className="align-right money">{formatMoney(String(row.principal_amount ?? "0"))}</td>
                    <td className="align-right money">{formatMoney(String(row.interest_amount ?? "0"))}</td>
                    <td className="align-right money" style={{ fontWeight: 600 }}>
                      {formatMoney(String(row.ending_balance ?? "0"))}
                    </td>
                  </tr>
                ))
              )}
            </tbody>
          </table>
        </div>
      ) : (
        <form
          id="loan-activity-form"
          onSubmit={(e) => void handleSubmit(e)}
          style={{ display: "flex", flexDirection: "column", gap: 10 }}
        >
          <div className="form-grid">
            <div className="field">
              <label htmlFor="la-date">Transaction Date</label>
              <input
                id="la-date"
                type="date"
                className="input mono"
                value={date}
                onChange={(e) => setDate(e.target.value)}
                required
              />
            </div>
            <div className="field">
              <label htmlFor="la-bank">Bank Account GL</label>
              <input
                id="la-bank"
                className="input mono"
                value={bankAccount}
                onChange={(e) => setBankAccount(e.target.value)}
              />
            </div>
          </div>

          {tab === "pay" ? (
            <>
              <div className="form-grid">
                <div className="field">
                  <label htmlFor="la-total-pmt">Total Payment (Auto-Split P + I)</label>
                  <input
                    id="la-total-pmt"
                    className="input mono num"
                    value={totalPayment}
                    onChange={(e) => setTotalPayment(e.target.value)}
                  />
                </div>
                <div className="field">
                  <label htmlFor="la-princ">Explicit Principal Override (Optional)</label>
                  <input
                    id="la-princ"
                    className="input mono num"
                    placeholder="Auto"
                    value={principalOverride}
                    onChange={(e) => setPrincipalOverride(e.target.value)}
                  />
                </div>
                <div className="field">
                  <label htmlFor="la-int">Explicit Interest Override (Optional)</label>
                  <input
                    id="la-int"
                    className="input mono num"
                    placeholder="Auto"
                    value={interestOverride}
                    onChange={(e) => setInterestOverride(e.target.value)}
                  />
                </div>
              </div>
              <label style={{ display: "flex", alignItems: "center", gap: 6 }}>
                <input
                  type="checkbox"
                  checked={useActual365}
                  onChange={(e) => setUseActual365(e.target.checked)}
                />
                <span>Use Actual/365 daily accrued interest calculation (Operating LOC)</span>
              </label>
            </>
          ) : (
            <div className="field">
              <label htmlFor="la-draw-amt">Draw Amount ($)</label>
              <input
                id="la-draw-amt"
                className="input mono num"
                value={drawAmount}
                onChange={(e) => setDrawAmount(e.target.value)}
                required
              />
            </div>
          )}

          <div className="field">
            <label htmlFor="la-memo">Memo</label>
            <input
              id="la-memo"
              className="input"
              value={memo}
              onChange={(e) => setMemo(e.target.value)}
            />
          </div>
        </form>
      )}
    </DrawerModal>
  );
}

export interface RecordFuelPurchaseModalProps {
  open: boolean;
  onClose: () => void;
  defaultFarmingUse: boolean;
}

export function RecordFuelPurchaseModal({
  open,
  onClose,
  defaultFarmingUse,
}: RecordFuelPurchaseModalProps) {
  const { activeTenant, isLiveServerConnected, pushToast, reportApiError } = useAppState();
  const queryClient = useQueryClient();

  const [purchaseId, setPurchaseId] = useState(() => `FUEL-${todayIsoDate().replace(/-/g, "")}-01`);
  const [date, setDate] = useState(todayIsoDate);
  const [vendorName, setVendorName] = useState("");
  const [fuelKind, setFuelKind] = useState("undyed_off_road_diesel");
  const [gallons, setGallons] = useState("450");
  const [totalCost, setTotalCost] = useState("1575.00");
  const [farmingUse, setFarmingUse] = useState(defaultFarmingUse);
  const [postToLedger, setPostToLedger] = useState(true);
  const [paidFromAccount, setPaidFromAccount] = useState("1100");
  const [enterpriseTag, setEnterpriseTag] = useState("");
  const [notes, setNotes] = useState("");
  const [submitting, setSubmitting] = useState(false);

  useEffect(() => {
    if (!open) return;
    setPurchaseId(`FUEL-${todayIsoDate().replace(/-/g, "")}-${Math.floor(10 + Math.random() * 89)}`);
    setFarmingUse(defaultFarmingUse);
  }, [open, defaultFarmingUse]);

  const estimatedCredit = useMemo(() => {
    const gal = parseDecimal(gallons);
    if (fuelKind === "undyed_off_road_diesel") return gal * 0.243;
    if (fuelKind === "off_road_gasoline") return gal * 0.183;
    return 0;
  }, [fuelKind, gallons]);

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    const payload = {
      purchase_id: purchaseId.trim(),
      date,
      vendor_name: vendorName.trim() || "Fuel Supplier",
      fuel_kind: fuelKind,
      gallons: parseDecimal(gallons).toFixed(3),
      total_cost: parseDecimal(totalCost).toFixed(2),
      farming_use: farmingUse,
      post_to_ledger: postToLedger,
      paid_from_account: paidFromAccount,
      ...(enterpriseTag.trim() ? { enterprise_tag: enterpriseTag.trim() } : {}),
      notes: notes.trim(),
    };

    if (!isLiveServerConnected) {
      pushToast({ tone: "info", title: "Not saved", detail: "Bomcad isn't connected to your company." });
      onClose();
      return;
    }

    setSubmitting(true);
    try {
      await bomcadApi.booksOp(activeTenant, "books.fuel.record", payload);
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["books-fuel-summary", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["books-fuel-list", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["statements", activeTenant] }),
      ]);
      pushToast({
        tone: "ok",
        title: `Recorded Fuel Purchase ${payload.purchase_id} (${gallons} gal)`,
        detail: `Estimated Form 4136 refundable credit: ${formatMoney(estimatedCredit)}.`,
      });
      onClose();
    } catch (err) {
      reportApiError("Record fuel purchase", err);
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <DrawerModal
      open={open}
      onClose={onClose}
      title="Log Off-Road / Highway Fuel Purchase (Form 4136)"
      subtitle="Separates dyed off-road diesel ($0 credit), undyed off-road diesel ($0.243/gal), and off-road gas ($0.183/gal)"
      width="md"
      testId="record-fuel-drawer"
      footer={
        <>
          <button type="button" className="btn" onClick={onClose}>
            Cancel
          </button>
          <button
            type="submit"
            form="record-fuel-form"
            className="btn btn-primary"
            disabled={submitting}
          >
            <Fuel size={13} />
            <span>{submitting ? "Recording…" : "Record Fuel Purchase"}</span>
          </button>
        </>
      }
    >
      <form
        id="record-fuel-form"
        onSubmit={(e) => void handleSubmit(e)}
        style={{ display: "flex", flexDirection: "column", gap: 10 }}
      >
        <div className="form-grid">
          <div className="field">
            <label htmlFor="fuel-date">Purchase Date</label>
            <input
              id="fuel-date"
              type="date"
              className="input mono"
              value={date}
              onChange={(e) => setDate(e.target.value)}
              required
            />
          </div>
          <div className="field">
            <label htmlFor="fuel-vendor">Fuel Supplier</label>
            <input
              id="fuel-vendor"
              className="input"
              placeholder="e.g. Frontier Co-op / QuikTrip"
              value={vendorName}
              onChange={(e) => setVendorName(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="fuel-kind">IRS Fuel Class</label>
            <select
              id="fuel-kind"
              className="select"
              value={fuelKind}
              onChange={(e) => setFuelKind(e.target.value)}
            >
              <option value="undyed_off_road_diesel">
                Undyed Off-Road Diesel ($0.243/gal Form 4136 credit)
              </option>
              <option value="off_road_gasoline">
                Off-Road Gasoline — Mowers/Equip ($0.183/gal credit)
              </option>
              <option value="dyed_off_road_diesel">
                Dyed Off-Road Diesel (Tax-free at rack, $0.00 credit)
              </option>
              <option value="highway_diesel">Highway Diesel ($0.00 credit)</option>
              <option value="highway_gasoline">Highway Gasoline ($0.00 credit)</option>
            </select>
          </div>
        </div>

        <div className="form-grid">
          <div className="field">
            <label htmlFor="fuel-gal">Gallons</label>
            <input
              id="fuel-gal"
              className="input mono num"
              value={gallons}
              onChange={(e) => setGallons(e.target.value)}
              required
            />
          </div>
          <div className="field">
            <label htmlFor="fuel-cost">Total Cost ($)</label>
            <input
              id="fuel-cost"
              className="input mono num"
              value={totalCost}
              onChange={(e) => setTotalCost(e.target.value)}
              required
            />
          </div>
          <div className="field">
            <label htmlFor="fuel-acct">Paid From GL</label>
            <select
              id="fuel-acct"
              className="select mono"
              value={paidFromAccount}
              onChange={(e) => setPaidFromAccount(e.target.value)}
              disabled={!postToLedger}
            >
              <option value="1100">1100 — Operating Checking</option>
              <option value="2050">2050 — Business Credit Card</option>
            </select>
          </div>
          <div className="field">
            <label htmlFor="fuel-ent">Enterprise Tag</label>
            <input
              id="fuel-ent"
              className="input"
              placeholder="e.g. corn-2026 / crew-1"
              value={enterpriseTag}
              onChange={(e) => setEnterpriseTag(e.target.value)}
            />
          </div>
        </div>

        <label style={{ display: "flex", alignItems: "center", gap: 6 }}>
          <input
            type="checkbox"
            checked={farmingUse}
            onChange={(e) => setFarmingUse(e.target.checked)}
          />
          <span>IRS Type of Use 1 (Farming) — uncheck for Type of Use 2 (Off-Highway Business)</span>
        </label>
        <div
          style={{
            display: "flex",
            flexDirection: "column",
            gap: 4,
            padding: "8px 10px",
            borderRadius: "var(--radius-sm)",
            border: "1px solid var(--border-hairline)",
          }}
        >
          <label style={{ display: "flex", alignItems: "center", gap: 6, fontWeight: 500 }}>
            <input
              type="checkbox"
              checked={postToLedger}
              onChange={(e) => setPostToLedger(e.target.checked)}
              data-testid="fuel-post-to-ledger-checkbox"
            />
            <span>Also post expense to General Ledger (Dr Fuel &amp; Oil / Cr Paid From GL)</span>
          </label>
          <span style={{ fontSize: "var(--text-xs)", color: "var(--ink-muted)", paddingLeft: 20 }}>
            {postToLedger
              ? "Posts a new fuel expense journal entry and logs gallons for Form 4136. Uncheck if you already recorded this delivery via a check, bill, or receipt."
              : "Gallons-only Form 4136 log — tracks the refundable fuel tax credit without posting a duplicate GL expense entry."}
          </span>
        </div>

        <div className="field">
          <label htmlFor="fuel-notes">Notes</label>
          <input
            id="fuel-notes"
            className="input"
            value={notes}
            onChange={(e) => setNotes(e.target.value)}
          />
        </div>

        <div className="banner banner-info" style={{ justifyContent: "space-between" }}>
          <span>Estimated IRS Form 4136 Refundable Credit for this delivery</span>
          <strong className="money">{formatMoney(estimatedCredit)}</strong>
        </div>
      </form>
    </DrawerModal>
  );
}
