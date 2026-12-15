import React, { useEffect, useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  CheckCircle2,
  FileSpreadsheet,
  Handshake,
  Landmark,
  Plus,
  Scale,
  Sprout,
  Truck,
  Warehouse,
} from "lucide-react";
import { bomcadApi } from "../../../api/client";
import { DrawerModal } from "../../../components/DrawerModal";
import { formatMoney, formatShortDate, parseDecimal, todayIsoDate } from "../../../lib/format";
import { consumeNavHint, useNavHintListener } from "../../../lib/navHints";
import { useAppState } from "../../../state/AppStateContext";
import type {
  AgCccLoanRecord,
  AgCccLoanSettlementRecord,
  AgCccLoanTaxElection,
  AgCccSettlementKind,
  AgCoopEquityRedemptionRecord,
  AgCropShareEntryKind,
  AgCropShareLandlordStatement,
  AgCropShareLeaseRecord,
  AgCropShareSplitRecord,
  AgGrainBinSummary,
  AgGrainContractKind,
  AgGrainContractRecord,
  AgGrainScaleTicketRecord,
  AgPatronageDividendRecord,
} from "../../../types/domain";
import { defaultTaxYear, TaxYearSelect } from "./CompanyTaxInfoModal";
import { SearchSelect } from "./SearchSelect";

function asArray<T>(raw: unknown, fallbackKey?: string): T[] {
  if (Array.isArray(raw)) return raw as T[];
  if (raw && typeof raw === "object" && fallbackKey) {
    const val = (raw as Record<string, unknown>)[fallbackKey];
    if (Array.isArray(val)) return val as T[];
  }
  return [];
}

/** The landlord a crop-share lease is with, keyed by name so each landlord's leases group together. */
function landlordIdForName(name: string): string {
  const slug = name
    .toUpperCase()
    .replace(/[^A-Z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "")
    .slice(0, 18);
  return `LL-${slug || Date.now().toString().slice(-4)}`;
}

function addMonthsIso(baseIso: string, months: number): string {
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(baseIso);
  if (!m) return baseIso;
  const dt = new Date(Number(m[1]), Number(m[2]) - 1 + months, Number(m[3]));
  return `${dt.getFullYear()}-${String(dt.getMonth() + 1).padStart(2, "0")}-${String(dt.getDate()).padStart(2, "0")}`;
}

type FarmRegisterTab =
  | "tickets"
  | "contracts"
  | "bins"
  | "patronage"
  | "ccc"
  | "crop_share";

const FARM_REGISTER_TABS: FarmRegisterTab[] = [
  "tickets",
  "contracts",
  "bins",
  "patronage",
  "ccc",
  "crop_share",
];

const CONTRACT_KIND_LABELS: Record<string, string> = {
  deferred_payment_sec453: "Deferred Payment (IRC § 453)",
  deferred_payment_sec451d: "Deferred Payment (IRC § 453)",
  deferred_payment: "Deferred Payment (IRC § 453)",
  cash_forward: "Cash Forward",
  basis: "Basis Contract",
  hedge_to_arrive: "Hedge-to-Arrive (HTA)",
};

function isDeferredGrainContractKind(kind: string): boolean {
  return (
    kind === "deferred_payment_sec453" ||
    kind === "deferred_payment_sec451d" ||
    kind === "deferred_payment"
  );
}

const CCC_SETTLEMENT_LABELS: Record<string, string> = {
  cash_repayment: "Cash Repayment / MLG",
  ldp_payment: "Loan Deficiency Payment (LDP)",
  commodity_forfeiture: "Commodity Forfeiture",
};

interface DeferredInvoiceRecord {
  invoice_id: string;
  date?: string;
  due_date?: string;
  customer_name?: string;
  grand_total?: string;
  open_amount?: string;
  status?: string;
  customer_po?: string;
}

interface DeferredInvoiceCandidate {
  invoiceId: string;
  ticketId?: string;
  deliveryDate?: string;
  dueDate?: string;
  customerName: string;
  openAmount: number;
  originalAmount: number;
  isSettled: boolean;
  matchKind: "contract" | "buyer";
}

export function FarmRegistersPanel() {
  const {
    activeTenant,
    activeTenantObj,
    isLiveServerConnected,
    liveAuthenticated,
    inspect,
    pushToast,
    reportApiError,
  } = useAppState();
  const queryClient = useQueryClient();
  const companyCode = activeTenantObj?.companies?.[0];

  const [tab, setTab] = useState<FarmRegisterTab>("tickets");
  useNavHintListener(() => {
    const requested = consumeNavHint("bomcad.books.farmRegisterTab");
    const next = FARM_REGISTER_TABS.find((t) => t === requested);
    if (next) setTab(next);
  });
  const [taxYear, setTaxYear] = useState<number>(() => defaultTaxYear());
  const [submitting, setSubmitting] = useState(false);

  // Active modals
  const [ticketModalOpen, setTicketModalOpen] = useState(false);
  const [contractModalOpen, setContractModalOpen] = useState(false);
  const [binDepositOpen, setBinDepositOpen] = useState(false);
  const [patronageModalOpen, setPatronageModalOpen] = useState(false);
  const [redeemModalOpen, setRedeemModalOpen] = useState(false);
  const [cccModalOpen, setCccModalOpen] = useState(false);
  const [settleLoanTarget, setSettleLoanTarget] = useState<AgCccLoanRecord | null>(null);
  const [leaseModalOpen, setLeaseModalOpen] = useState(false);
  const [splitModalLease, setSplitModalLease] = useState<AgCropShareLeaseRecord | null>(null);

  // Queries for all 6 farm registers
  const ticketsQuery = useQuery({
    queryKey: ["ag-grain-tickets", activeTenant, taxYear],
    queryFn: () => bomcadApi.listAgGrainTickets(activeTenant, { company: companyCode, tax_year: taxYear }),
    enabled: liveAuthenticated,
    retry: false,
  });

  const allYearsTicketsQuery = useQuery({
    queryKey: ["ag-grain-tickets", activeTenant, "all-years"],
    queryFn: () => bomcadApi.listAgGrainTickets(activeTenant, { company: companyCode }),
    enabled: liveAuthenticated,
    retry: false,
  });

  const invoicesQuery = useQuery({
    queryKey: ["books-invoices", activeTenant],
    queryFn: () =>
      bomcadApi.booksOp<unknown>(activeTenant, "books.invoices.list", {
        as_of: todayIsoDate(),
        ...(companyCode ? { company: companyCode } : {}),
      }),
    enabled: liveAuthenticated,
    retry: false,
  });

  const contractsQuery = useQuery({
    queryKey: ["ag-grain-contracts", activeTenant],
    queryFn: () => bomcadApi.listAgGrainContracts(activeTenant, companyCode),
    enabled: liveAuthenticated,
    retry: false,
  });

  const binsQuery = useQuery({
    queryKey: ["ag-grain-bins", activeTenant],
    queryFn: () => bomcadApi.listAgGrainBins(activeTenant, companyCode),
    enabled: liveAuthenticated,
    retry: false,
  });

  const patronageQuery = useQuery({
    queryKey: ["ag-patronage", activeTenant, taxYear],
    queryFn: () => bomcadApi.listAgPatronage(activeTenant, { company: companyCode, tax_year: taxYear }),
    enabled: liveAuthenticated,
    retry: false,
  });

  const redemptionsQuery = useQuery({
    queryKey: ["ag-patronage-redemptions", activeTenant, taxYear],
    queryFn: () =>
      bomcadApi.listAgPatronageRedemptions(activeTenant, { company: companyCode, tax_year: taxYear }),
    enabled: liveAuthenticated,
    retry: false,
  });

  const cccLoansQuery = useQuery({
    queryKey: ["ag-ccc-loans", activeTenant],
    queryFn: () => bomcadApi.listAgCccLoans(activeTenant, companyCode),
    enabled: liveAuthenticated,
    retry: false,
  });

  const cccSettlementsQuery = useQuery({
    queryKey: ["ag-ccc-settlements", activeTenant],
    queryFn: () => bomcadApi.listAgCccLoanSettlements(activeTenant, { company: companyCode }),
    enabled: liveAuthenticated,
    retry: false,
  });

  const cropShareLeasesQuery = useQuery({
    queryKey: ["ag-crop-share-leases", activeTenant],
    queryFn: () => bomcadApi.listAgCropShareLeases(activeTenant, companyCode),
    enabled: liveAuthenticated,
    retry: false,
  });

  const cropShareSplitsQuery = useQuery({
    queryKey: ["ag-crop-share-splits", activeTenant, taxYear],
    queryFn: () =>
      bomcadApi.listAgCropShareSplits(activeTenant, { company: companyCode, tax_year: taxYear }),
    enabled: liveAuthenticated,
    retry: false,
  });

  const cropShareSummaryQuery = useQuery({
    queryKey: ["ag-crop-share-summary", activeTenant, taxYear],
    queryFn: () =>
      bomcadApi.getAgCropShareSummary(activeTenant, { company: companyCode, tax_year: taxYear }),
    enabled: liveAuthenticated,
    retry: false,
  });

  const coaQuery = useQuery({
    queryKey: ["books-accounts", activeTenant],
    queryFn: () => bomcadApi.booksOp<unknown>(activeTenant, "books.accounts.list", {}),
    enabled: liveAuthenticated,
    retry: false,
  });

  const liveCoaAccounts = useMemo<Array<{ code: string; name: string; accountType: string; role: string }>>(() => {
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
        accountType: String(a.account_type ?? "").toLowerCase(),
        role: String(a.role ?? "").toLowerCase(),
      }));
  }, [coaQuery.data]);

  const defaultCropRevenueAcct = useMemo(() => {
    for (const code of ["4120", "4000", "4125"]) {
      if (liveCoaAccounts.some((a) => a.code === code)) return code;
    }
    const firstRev = liveCoaAccounts.find(
      (a) => a.accountType.includes("revenue") || a.role === "revenue" || a.code.startsWith("4"),
    );
    return firstRev?.code ?? "4120";
  }, [liveCoaAccounts]);

  const defaultSharedInputAcct = useMemo(() => {
    for (const code of ["6170", "6260", "6280", "6100"]) {
      if (liveCoaAccounts.some((a) => a.code === code)) return code;
    }
    const firstExp = liveCoaAccounts.find(
      (a) => a.accountType.includes("expense") || a.role === "expense" || a.code.startsWith("6"),
    );
    return firstExp?.code ?? "6170";
  }, [liveCoaAccounts]);

  const tickets = useMemo(
    () => asArray<AgGrainScaleTicketRecord>(ticketsQuery.data, "tickets"),
    [ticketsQuery.data],
  );
  const allYearsTickets = useMemo(() => {
    const all = asArray<AgGrainScaleTicketRecord>(allYearsTicketsQuery.data, "tickets");
    if (all.length === 0) return tickets;
    const seen = new Set(all.map((t) => t.ticket_id));
    const merged = [...all];
    for (const t of tickets) {
      if (!seen.has(t.ticket_id)) merged.push(t);
    }
    return merged;
  }, [allYearsTicketsQuery.data, tickets]);
  const deferredInvoices = useMemo(
    () => asArray<DeferredInvoiceRecord>(invoicesQuery.data, "invoices"),
    [invoicesQuery.data],
  );
  const contracts = useMemo(
    () => asArray<AgGrainContractRecord>(contractsQuery.data, "contracts"),
    [contractsQuery.data],
  );
  const bins = useMemo(
    () => asArray<AgGrainBinSummary>(binsQuery.data, "bins"),
    [binsQuery.data],
  );
  const patronageList = useMemo(
    () => asArray<AgPatronageDividendRecord>(patronageQuery.data, "dividends"),
    [patronageQuery.data],
  );
  const redemptions = useMemo(
    () => asArray<AgCoopEquityRedemptionRecord>(redemptionsQuery.data, "redemptions"),
    [redemptionsQuery.data],
  );
  const cccLoans = useMemo(
    () => asArray<AgCccLoanRecord>(cccLoansQuery.data, "loans"),
    [cccLoansQuery.data],
  );
  const cccSettlements = useMemo(
    () => asArray<AgCccLoanSettlementRecord>(cccSettlementsQuery.data, "settlements"),
    [cccSettlementsQuery.data],
  );
  const leases = useMemo(
    () => asArray<AgCropShareLeaseRecord>(cropShareLeasesQuery.data, "leases"),
    [cropShareLeasesQuery.data],
  );
  const splits = useMemo(
    () => asArray<AgCropShareSplitRecord>(cropShareSplitsQuery.data, "splits"),
    [cropShareSplitsQuery.data],
  );
  const landlordSummaries = useMemo(
    () => asArray<AgCropShareLandlordStatement>(cropShareSummaryQuery.data, "statements"),
    [cropShareSummaryQuery.data],
  );

  // 1. Scale Ticket Draft State
  const [tktId, setTktId] = useState(() => `TKT-${todayIsoDate().replace(/-/g, "")}-01`);
  const [tktDate, setTktDate] = useState(todayIsoDate);
  const [tktElevator, setTktElevator] = useState("Cargill Grain Elevator");
  const [tktCommodity, setTktCommodity] = useState("corn");
  const [tktCropYear, setTktCropYear] = useState(() => String(new Date().getFullYear()));
  const [tktBinId, setTktBinId] = useState("");
  const [tktContractId, setTktContractId] = useState("");
  const [tktGrossBu, setTktGrossBu] = useState("1050.00");
  const [tktMoisture, setTktMoisture] = useState("16.5");
  const [tktShrinkBu, setTktShrinkBu] = useState("22.05");
  const [tktPrice, setTktPrice] = useState("4.4500");
  const [tktDrying, setTktDrying] = useState("145.00");
  const [tktStorage, setTktStorage] = useState("0.00");
  const [tktCheckoff, setTktCheckoff] = useState("10.28");
  const [tktHauling, setTktHauling] = useState("0.00");
  const [tktOtherDed, setTktOtherDed] = useState("0.00");
  const [tktDeferredDate, setTktDeferredDate] = useState("");
  const [tktDepositAcct, setTktDepositAcct] = useState("1100");
  const [tktEnterprise, setTktEnterprise] = useState("corn-2026");
  const [tktFieldTract, setTktFieldTract] = useState("");
  const [tktNotes, setTktNotes] = useState("");

  // 2. Grain Contract Draft State
  const [ctrId, setCtrId] = useState(() => `CTR-${todayIsoDate().replace(/-/g, "")}-01`);
  const [ctrBuyer, setCtrBuyer] = useState("Cargill Grain Elevator");
  const [ctrCommodity, setCtrCommodity] = useState("corn");
  const [ctrCropYear, setCtrCropYear] = useState(() => String(new Date().getFullYear()));
  const [ctrKind, setCtrKind] = useState<AgGrainContractKind>("deferred_payment_sec453");
  const [ctrBushels, setCtrBushels] = useState("10000.00");
  const [ctrFutures, setCtrFutures] = useState("");
  const [ctrBasis, setCtrBasis] = useState("");
  const [ctrCashPrice, setCtrCashPrice] = useState("4.5500");
  const [ctrDeliveryStart, setCtrDeliveryStart] = useState(todayIsoDate);
  const [ctrDeliveryEnd, setCtrDeliveryEnd] = useState(() => addMonthsIso(todayIsoDate(), 2));
  const [ctrDeferredDate, setCtrDeferredDate] = useState(
    () => `${new Date().getFullYear() + 1}-01-15`,
  );
  const [ctrEnterprise, setCtrEnterprise] = useState("corn-2026");
  const [ctrNotes, setCtrNotes] = useState("");

  // 3. Bin Deposit Draft State
  const [binDepId, setBinDepId] = useState(() => `BINDEP-${todayIsoDate().replace(/-/g, "")}-01`);
  const [binDepDate, setBinDepDate] = useState(todayIsoDate);
  const [binDepBinId, setBinDepBinId] = useState("BIN-SOUTH-01");
  const [binDepCommodity, setBinDepCommodity] = useState("corn");
  const [binDepCropYear, setBinDepCropYear] = useState(() => String(new Date().getFullYear()));
  const [binDepGrossBu, setBinDepGrossBu] = useState("4500.00");
  const [binDepMoisture, setBinDepMoisture] = useState("15.2");
  const [binDepShrinkBu, setBinDepShrinkBu] = useState("45.00");
  const [binDepField, setBinDepField] = useState("North 80");
  const [binDepEnterprise, setBinDepEnterprise] = useState("corn-2026");

  // 4. 1099-PATR & Equity Redemption Draft State
  const [patrId, setPatrId] = useState(() => `PATR-${todayIsoDate().replace(/-/g, "")}-01`);
  const [patrDate, setPatrDate] = useState(todayIsoDate);
  const [patrCoop, setPatrCoop] = useState("Frontier Ag Co-op");
  const [patrTin, setPatrTin] = useState("");
  const [patrCash, setPatrCash] = useState("4200.00");
  const [patrQualEq, setPatrQualEq] = useState("2800.00");
  const [patrNonQualEq, setPatrNonQualEq] = useState("500.00");
  const [patrDpad, setPatrDpad] = useState("650.00");
  const [patrDepositAcct, setPatrDepositAcct] = useState("1100");
  const [patrEnterprise, setPatrEnterprise] = useState("");

  const [redId, setRedId] = useState(() => `RED-${todayIsoDate().replace(/-/g, "")}-01`);
  const [redDate, setRedDate] = useState(todayIsoDate);
  const [redCoop, setRedCoop] = useState("Frontier Ag Co-op");
  const [redQualAmt, setRedQualAmt] = useState("1500.00");
  const [redNonQualAmt, setRedNonQualAmt] = useState("0.00");
  const [redDepositAcct, setRedDepositAcct] = useState("1100");
  const [redNotes, setRedNotes] = useState("");

  // 5. CCC Loan & Settlement Draft State
  const [cccId, setCccId] = useState(() => `CCC-${todayIsoDate().replace(/-/g, "")}-01`);
  const [cccDate, setCccDate] = useState(todayIsoDate);
  const [cccMatDate, setCccMatDate] = useState(() => addMonthsIso(todayIsoDate(), 9));
  const [cccCommodity, setCccCommodity] = useState("corn");
  const [cccCropYear, setCccCropYear] = useState(() => String(new Date().getFullYear()));
  const [cccBushels, setCccBushels] = useState("20000.00");
  const [cccRate, setCccRate] = useState("2.2000");
  const [cccApr, setCccApr] = useState("5.125");
  const [cccElection, setCccElection] = useState<AgCccLoanTaxElection>("loan_liability");
  const [cccEnterprise, setCccEnterprise] = useState("corn-2026");

  const [settleId, setSettleId] = useState(() => `CCCSET-${todayIsoDate().replace(/-/g, "")}-01`);
  const [settleDate, setSettleDate] = useState(todayIsoDate);
  const [settleKind, setSettleKind] = useState<AgCccSettlementKind>("cash_repayment");
  const [settlePrincipal, setSettlePrincipal] = useState("0.00");
  const [settleCash, setSettleCash] = useState("0.00");
  const [settleInterest, setSettleInterest] = useState("0.00");
  const [settleBank, setSettleBank] = useState("1100");
  const [settleNotes, setSettleNotes] = useState("");

  // 6. Crop-Share Lease & Split Draft State
  const [leaseId, setLeaseId] = useState(() => `CSL-${todayIsoDate().slice(0, 4)}-01`);
  const [leaseLandlordName, setLeaseLandlordName] = useState("");
  const [leaseTract, setLeaseTract] = useState("West Quarter (160 ac)");
  const [leaseAcres, setLeaseAcres] = useState("160");
  const [leaseOpShare, setLeaseOpShare] = useState("50");
  const [leaseLlShare, setLeaseLlShare] = useState("50");
  const [leaseShareInputs, setLeaseShareInputs] = useState(true);
  const [leaseStart, setLeaseStart] = useState(() => `${new Date().getFullYear()}-03-01`);
  const [leaseEnd, setLeaseEnd] = useState(() => `${new Date().getFullYear() + 1}-02-28`);
  const [leaseNotes, setLeaseNotes] = useState("");

  const [splitId, setSplitId] = useState(() => `CSS-${todayIsoDate().replace(/-/g, "")}-01`);
  const [splitDate, setSplitDate] = useState(todayIsoDate);
  const [splitKind, setSplitKind] = useState<AgCropShareEntryKind>("grain_sale");
  const [splitDesc, setSplitDesc] = useState("");
  const [splitTotal, setSplitTotal] = useState("12000.00");
  const [splitOpAcct, setSplitOpAcct] = useState("4120");
  const [splitSettleAcct, setSplitSettleAcct] = useState("1100");
  const [splitPostGl, setSplitPostGl] = useState(true);
  const [splitEnterprise, setSplitEnterprise] = useState("corn-2026");

  // Deferred Payment Receipt modal state (for IRC § 453 deferred contracts)
  const [deferredPayContract, setDeferredPayContract] = useState<AgGrainContractRecord | null>(null);
  const [deferredPayInvoiceId, setDeferredPayInvoiceId] = useState("");
  const [deferredPayInvoiceTouched, setDeferredPayInvoiceTouched] = useState(false);
  const [deferredPayAllowManual, setDeferredPayAllowManual] = useState(false);
  const [deferredPayDate, setDeferredPayDate] = useState(todayIsoDate);
  const [deferredPayAmount, setDeferredPayAmount] = useState("0.00");
  const [deferredPayBank, setDeferredPayBank] = useState("1100");
  const [deferredPayMemo, setDeferredPayMemo] = useState("");

  useEffect(() => {
    if (liveCoaAccounts.length === 0) return;
    if (!liveCoaAccounts.some((a) => a.code === splitOpAcct)) {
      setSplitOpAcct(splitKind === "grain_sale" ? defaultCropRevenueAcct : defaultSharedInputAcct);
    }
  }, [liveCoaAccounts, splitKind, defaultCropRevenueAcct, defaultSharedInputAcct]);

  const invalidateAllFarm = async () => {
    await Promise.all([
      queryClient.invalidateQueries({ queryKey: ["ag-grain-tickets", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["ag-grain-contracts", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["ag-grain-bins", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["ag-patronage", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["ag-patronage-redemptions", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["ag-ccc-loans", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["ag-ccc-settlements", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["ag-crop-share-leases", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["ag-crop-share-splits", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["ag-crop-share-summary", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["finance-journal", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["statements", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["dimension-pnl", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["overview", activeTenant] }),
    ]);
  };

  const openDeliverAgainstContract = (ctr: AgGrainContractRecord) => {
    setTktId(`TKT-${todayIsoDate().replace(/-/g, "")}-${Math.floor(10 + Math.random() * 89)}`);
    setTktDate(todayIsoDate());
    setTktElevator(ctr.buyer_name);
    setTktCommodity(ctr.commodity);
    setTktCropYear(String(ctr.crop_year));
    setTktContractId(ctr.contract_id);
    setTktGrossBu(ctr.remaining_bushels || ctr.contracted_bushels);
    setTktShrinkBu("0.00");
    setTktPrice(ctr.cash_price || "4.4500");
    setTktDeferredDate(ctr.deferred_payment_date || "");
    setTktEnterprise(ctr.enterprise_tag || `${ctr.commodity}-${ctr.crop_year}`);
    setTktNotes(`Delivery against contract ${ctr.contract_id}`);
    setTicketModalOpen(true);
  };

  const openHaulFromBin = (bin: AgGrainBinSummary) => {
    setTktId(`TKT-${todayIsoDate().replace(/-/g, "")}-${Math.floor(10 + Math.random() * 89)}`);
    setTktDate(todayIsoDate());
    setTktBinId(bin.bin_id);
    setTktCommodity(bin.commodity);
    setTktCropYear(String(bin.crop_year));
    setTktContractId("");
    setTktGrossBu(bin.on_hand_bushels || bin.total_deposited_bushels || "1000");
    setTktMoisture(bin.weighted_moisture_pct || "15.00");
    setTktShrinkBu("0.00");
    setTktDeferredDate("");
    setTktEnterprise(`${bin.commodity}-${bin.crop_year}`);
    setTktNotes(`Hauled / sold from on-farm bin ${bin.bin_id}`);
    setTicketModalOpen(true);
  };

  const getDeferredInvoiceCandidates = (ctr: AgGrainContractRecord): DeferredInvoiceCandidate[] => {
    const invoiceById = new Map<string, DeferredInvoiceRecord>();
    for (const inv of deferredInvoices) {
      if (inv?.invoice_id) invoiceById.set(inv.invoice_id, inv);
    }
    const buyerNorm = ctr.buyer_name.trim().toLowerCase();
    const commodityNorm = ctr.commodity.trim().toLowerCase();
    const seen = new Set<string>();
    const out: DeferredInvoiceCandidate[] = [];

    const pushCandidate = (
      invoiceId: string,
      matchKind: "contract" | "buyer",
      ticket?: AgGrainScaleTicketRecord,
      inv?: DeferredInvoiceRecord,
    ) => {
      const trimmedId = invoiceId.trim();
      if (!trimmedId || seen.has(trimmedId)) return;
      seen.add(trimmedId);
      const resolvedInv = inv ?? invoiceById.get(trimmedId);
      const originalAmount = resolvedInv?.grand_total
        ? parseDecimal(resolvedInv.grand_total)
        : parseDecimal(ticket?.net_settlement_amount ?? "0");
      const openAmount =
        resolvedInv?.open_amount !== undefined
          ? parseDecimal(resolvedInv.open_amount)
          : originalAmount;
      const statusNorm = (resolvedInv?.status ?? "").trim().toLowerCase();
      const isSettled = Boolean(resolvedInv) && (statusNorm === "paid" || openAmount <= 0.004);
      out.push({
        invoiceId: trimmedId,
        ticketId: ticket?.ticket_id ?? resolvedInv?.customer_po,
        deliveryDate: ticket?.date ?? resolvedInv?.date,
        dueDate: ticket?.deferred_payment_date ?? resolvedInv?.due_date,
        customerName: ticket?.elevator_name ?? resolvedInv?.customer_name ?? ctr.buyer_name,
        openAmount: isSettled ? 0 : openAmount,
        originalAmount,
        isSettled,
        matchKind,
      });
    };

    for (const t of allYearsTickets) {
      if (t.contract_id === ctr.contract_id && t.is_deferred_payment && t.invoice_id) {
        pushCandidate(t.invoice_id, "contract", t);
      }
    }
    for (const t of allYearsTickets) {
      if (
        !t.contract_id &&
        t.is_deferred_payment &&
        t.invoice_id &&
        t.elevator_name.trim().toLowerCase() === buyerNorm &&
        t.commodity.trim().toLowerCase() === commodityNorm
      ) {
        pushCandidate(t.invoice_id, "buyer", t);
      }
    }
    for (const inv of deferredInvoices) {
      if (
        inv.invoice_id?.startsWith("GRAIN-DEF-") &&
        (inv.customer_name ?? "").trim().toLowerCase() === buyerNorm
      ) {
        pushCandidate(inv.invoice_id, "buyer", undefined, inv);
      }
    }

    return out.sort((a, b) => {
      if (a.isSettled !== b.isSettled) return a.isSettled ? 1 : -1;
      if (a.matchKind !== b.matchKind) return a.matchKind === "contract" ? -1 : 1;
      return (a.deliveryDate ?? "").localeCompare(b.deliveryDate ?? "");
    });
  };

  const activeDeferredCandidates = useMemo(
    () => (deferredPayContract ? getDeferredInvoiceCandidates(deferredPayContract) : []),
    [deferredPayContract, allYearsTickets, deferredInvoices],
  );
  const openDeferredCandidates = useMemo(
    () => activeDeferredCandidates.filter((c) => !c.isSettled),
    [activeDeferredCandidates],
  );
  const deferredContractHasDelivered =
    deferredPayContract !== null && parseDecimal(deferredPayContract.delivered_bushels) > 0;
  const deferredLookupLoading =
    liveAuthenticated &&
    Boolean(deferredPayContract) &&
    (allYearsTicketsQuery.isLoading || invoicesQuery.isLoading);
  const deferredManualFallbackBlocked =
    Boolean(deferredPayContract) &&
    deferredPayInvoiceId.trim().length === 0 &&
    (deferredContractHasDelivered || openDeferredCandidates.length > 0);

  useEffect(() => {
    if (!deferredPayContract || deferredPayInvoiceTouched || deferredPayInvoiceId.trim()) return;
    const best = openDeferredCandidates[0];
    if (best) {
      setDeferredPayInvoiceId(best.invoiceId);
      if (best.openAmount > 0) {
        setDeferredPayAmount(best.openAmount.toFixed(2));
      }
    }
  }, [deferredPayContract, deferredPayInvoiceTouched, deferredPayInvoiceId, openDeferredCandidates]);

  const openRecordDeferredPayment = (ctr: AgGrainContractRecord) => {
    const candidates = getDeferredInvoiceCandidates(ctr);
    const bestOpen = candidates.find((c) => !c.isSettled);
    const estAmount = bestOpen
      ? bestOpen.openAmount.toFixed(2)
      : (
          parseDecimal(ctr.delivered_bushels || ctr.contracted_bushels) *
          parseDecimal(ctr.cash_price || "4.45")
        ).toFixed(2);
    setDeferredPayContract(ctr);
    setDeferredPayInvoiceId(bestOpen?.invoiceId ?? "");
    setDeferredPayInvoiceTouched(false);
    setDeferredPayAllowManual(false);
    setDeferredPayDate(ctr.deferred_payment_date || todayIsoDate());
    setDeferredPayAmount(estAmount);
    setDeferredPayBank("1100");
    setDeferredPayMemo(
      `IRC § 453 deferred settlement — ${ctr.buyer_name} (${ctr.contract_id})`,
    );
  };

  const handleRecordDeferredPayment = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!deferredPayContract) return;
    const amt = parseDecimal(deferredPayAmount);
    if (amt <= 0) {
      pushToast({ tone: "warn", title: "Enter a positive payment amount" });
      return;
    }
    const invId = deferredPayInvoiceId.trim();
    if (
      !invId &&
      (deferredContractHasDelivered || openDeferredCandidates.length > 0) &&
      !deferredPayAllowManual
    ) {
      pushToast({
        tone: "warn",
        title: "Select a linked deferred invoice before posting",
        detail:
          "Posting an unlinked manual journal entry bypasses AR settlement and can double-count accrual revenue.",
      });
      return;
    }
    if (!isLiveServerConnected) {
      pushToast({
        tone: "ok",
        title: `Recorded Deferred Payment ${formatMoney(amt)} (${deferredPayContract.contract_id})`,
      });
      setDeferredPayContract(null);
      return;
    }
    setSubmitting(true);
    try {
      if (invId) {
        await bomcadApi.booksOp(activeTenant, "books.payments.collect", {
          payment_id: `DEFPAY-${deferredPayContract.contract_id}-${Date.now().toString().slice(-5)}`,
          invoice_id: invId,
          date: deferredPayDate,
          amount: amt.toFixed(2),
          deposit_account: deferredPayBank,
          reference: deferredPayMemo.trim() || `DEF-PAY:${deferredPayContract.contract_id}`,
          ...(companyCode ? { company: companyCode } : {}),
        });
      } else {
        await bomcadApi.booksOp(activeTenant, "books.journal.post", {
          entry_id: `DEFPAY-${deferredPayContract.contract_id}-${Date.now().toString().slice(-5)}`,
          date: deferredPayDate,
          reference: `DEF-PAY:${deferredPayContract.contract_id}`,
          memo: deferredPayMemo.trim() || `Deferred payment ${deferredPayContract.contract_id}`,
          ...(companyCode ? { company: companyCode } : {}),
          lines: [
            {
              account: deferredPayBank,
              debit: amt.toFixed(2),
              memo: deferredPayMemo.trim(),
            },
            {
              account: defaultCropRevenueAcct,
              credit: amt.toFixed(2),
              memo: deferredPayMemo.trim(),
              ...(deferredPayContract.enterprise_tag
                ? { dimensions: { enterprise: deferredPayContract.enterprise_tag } }
                : {}),
            },
          ],
        });
      }
      await Promise.all([
        invalidateAllFarm(),
        queryClient.invalidateQueries({ queryKey: ["books-invoices", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["books-undeposited", activeTenant] }),
      ]);
      pushToast({
        tone: "ok",
        title: `Recorded Deferred Payment (${formatMoney(amt)})`,
        detail: invId
          ? `Settled deferred invoice ${invId} into GL ${deferredPayBank} on ${deferredPayDate}.`
          : `Posted deferred grain proceeds into GL ${deferredPayBank} / ${defaultCropRevenueAcct}.`,
      });
      setDeferredPayContract(null);
    } catch (err) {
      reportApiError(`Record deferred payment for ${deferredPayContract.contract_id}`, err);
    } finally {
      setSubmitting(false);
    }
  };

  const openSettleCccLoan = (loan: AgCccLoanRecord) => {
    const defaultPrincipal =
      parseDecimal(loan.remaining_principal) > 0
        ? loan.remaining_principal
        : loan.principal_amount;
    setSettleLoanTarget(loan);
    setSettleId(`CCCSET-${todayIsoDate().replace(/-/g, "")}-${Math.floor(10 + Math.random() * 89)}`);
    setSettleDate(todayIsoDate());
    setSettleKind("cash_repayment");
    setSettlePrincipal(defaultPrincipal);
    setSettleCash(defaultPrincipal);
    setSettleInterest("0.00");
    setSettleBank("1100");
    setSettleNotes("");
  };

  const handleRecordTicket = async (e: React.FormEvent) => {
    e.preventDefault();
    const gross = parseDecimal(tktGrossBu);
    const shrink = Math.max(0, parseDecimal(tktShrinkBu));
    const net = Math.max(0, gross - shrink);
    if (!isLiveServerConnected) {
      pushToast({ tone: "ok", title: `Recorded Scale Ticket ${tktId} (preview)` });
      setTicketModalOpen(false);
      return;
    }
    setSubmitting(true);
    try {
      await bomcadApi.recordAgGrainTicket(activeTenant, {
        company: companyCode,
        ticket_id: tktId.trim(),
        date: tktDate,
        elevator_name: tktElevator.trim(),
        commodity: tktCommodity,
        crop_year: Number(tktCropYear) || new Date().getFullYear(),
        bin_id: tktBinId.trim() || undefined,
        contract_id: tktContractId.trim() || undefined,
        gross_bushels: gross.toFixed(2),
        moisture_pct: parseDecimal(tktMoisture).toFixed(2),
        shrink_bushels: shrink.toFixed(3),
        net_bushels: net.toFixed(3),
        price_per_bushel: parseDecimal(tktPrice).toFixed(4),
        drying_charge: parseDecimal(tktDrying).toFixed(2),
        storage_charge: parseDecimal(tktStorage).toFixed(2),
        checkoff_assessment: parseDecimal(tktCheckoff).toFixed(2),
        hauling_deduction: parseDecimal(tktHauling).toFixed(2),
        other_deductions: parseDecimal(tktOtherDed).toFixed(2),
        deferred_payment_date: tktDeferredDate.trim() || undefined,
        deposit_account: tktDepositAcct,
        enterprise_tag: tktEnterprise.trim() || undefined,
        field_tract: tktFieldTract.trim() || undefined,
        notes: tktNotes.trim(),
      });
      await invalidateAllFarm();
      pushToast({
        tone: "ok",
        title: `Posted Grain Scale Ticket ${tktId}`,
        detail: `${net.toFixed(2)} net bu ${tktCommodity} @ $${parseDecimal(tktPrice).toFixed(4)}/bu.`,
      });
      setTicketModalOpen(false);
    } catch (err) {
      reportApiError("Record grain scale ticket", err);
    } finally {
      setSubmitting(false);
    }
  };

  const handleUpsertContract = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!isLiveServerConnected) {
      pushToast({ tone: "ok", title: `Saved Grain Contract ${ctrId} (preview)` });
      setContractModalOpen(false);
      return;
    }
    setSubmitting(true);
    try {
      await bomcadApi.upsertAgGrainContract(activeTenant, {
        company: companyCode,
        contract_id: ctrId.trim(),
        buyer_name: ctrBuyer.trim(),
        commodity: ctrCommodity,
        crop_year: Number(ctrCropYear) || new Date().getFullYear(),
        contract_kind: ctrKind,
        contracted_bushels: parseDecimal(ctrBushels).toFixed(2),
        ...(ctrFutures.trim() ? { futures_price: parseDecimal(ctrFutures).toFixed(4) } : {}),
        ...(ctrBasis.trim() ? { basis: parseDecimal(ctrBasis).toFixed(4) } : {}),
        ...(ctrCashPrice.trim() ? { cash_price: parseDecimal(ctrCashPrice).toFixed(4) } : {}),
        delivery_start: ctrDeliveryStart,
        delivery_end: ctrDeliveryEnd,
        deferred_payment_date:
          isDeferredGrainContractKind(ctrKind) && ctrDeferredDate.trim()
            ? ctrDeferredDate.trim()
            : undefined,
        enterprise_tag: ctrEnterprise.trim() || undefined,
        notes: ctrNotes.trim(),
      });
      await invalidateAllFarm();
      pushToast({
        tone: "ok",
        title: `Saved Grain Contract ${ctrId}`,
        detail: `${CONTRACT_KIND_LABELS[ctrKind] ?? ctrKind} · ${parseDecimal(ctrBushels).toLocaleString()} bu.`,
      });
      setContractModalOpen(false);
    } catch (err) {
      reportApiError("Save grain contract", err);
    } finally {
      setSubmitting(false);
    }
  };

  const handleDepositBin = async (e: React.FormEvent) => {
    e.preventDefault();
    const gross = parseDecimal(binDepGrossBu);
    const shrink = Math.max(0, parseDecimal(binDepShrinkBu));
    const net = Math.max(0, gross - shrink);
    if (!isLiveServerConnected) {
      pushToast({ tone: "ok", title: `Deposited ${net.toFixed(0)} bu into ${binDepBinId} (preview)` });
      setBinDepositOpen(false);
      return;
    }
    setSubmitting(true);
    try {
      await bomcadApi.depositAgGrainBin(activeTenant, {
        company: companyCode,
        deposit_id: binDepId.trim(),
        date: binDepDate,
        bin_id: binDepBinId.trim(),
        commodity: binDepCommodity,
        crop_year: Number(binDepCropYear) || new Date().getFullYear(),
        gross_bushels: gross.toFixed(2),
        moisture_pct: parseDecimal(binDepMoisture).toFixed(2),
        shrink_bushels: shrink.toFixed(3),
        net_bushels: net.toFixed(3),
        field_tract: binDepField.trim() || undefined,
        enterprise_tag: binDepEnterprise.trim() || undefined,
      });
      await invalidateAllFarm();
      pushToast({
        tone: "ok",
        title: `Deposited ${net.toFixed(1)} net bu into ${binDepBinId}`,
        detail: `${binDepCommodity} (${binDepCropYear}) logged to on-farm bin inventory.`,
      });
      setBinDepositOpen(false);
    } catch (err) {
      reportApiError("Deposit grain to bin", err);
    } finally {
      setSubmitting(false);
    }
  };

  const handleRecordPatronage = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!isLiveServerConnected) {
      pushToast({ tone: "ok", title: `Recorded the ${patrCoop.trim() || "co-op"} 1099-PATR (preview)` });
      setPatronageModalOpen(false);
      return;
    }
    setSubmitting(true);
    try {
      await bomcadApi.recordAgPatronage(activeTenant, {
        company: companyCode,
        dividend_id: patrId.trim(),
        date: patrDate,
        tax_year: Number(patrDate.slice(0, 4)) || taxYear,
        coop_name: patrCoop.trim(),
        coop_tin: patrTin.trim() || undefined,
        cash_amount: parseDecimal(patrCash).toFixed(2),
        qualified_retained_equity: parseDecimal(patrQualEq).toFixed(2),
        nonqualified_retained_equity: parseDecimal(patrNonQualEq).toFixed(2),
        section_199a_g_dpad: parseDecimal(patrDpad).toFixed(2),
        deposit_account: patrDepositAcct,
        enterprise_tag: patrEnterprise.trim() || undefined,
      });
      await invalidateAllFarm();
      pushToast({
        tone: "ok",
        title: `Posted 1099-PATR from ${patrCoop.trim()}`,
        detail: `Cash ${formatMoney(patrCash)} · Qualified ${formatMoney(patrQualEq)} · Nonqualified Box 5 ${formatMoney(patrNonQualEq)}.`,
      });
      setPatronageModalOpen(false);
    } catch (err) {
      reportApiError("Record 1099-PATR patronage", err);
    } finally {
      setSubmitting(false);
    }
  };

  const handleRedeemEquity = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!isLiveServerConnected) {
      pushToast({ tone: "ok", title: `Redeemed ${redCoop.trim() || "co-op"} equity (preview)` });
      setRedeemModalOpen(false);
      return;
    }
    setSubmitting(true);
    try {
      await bomcadApi.redeemAgPatronage(activeTenant, {
        company: companyCode,
        redemption_id: redId.trim(),
        date: redDate,
        coop_name: redCoop.trim(),
        qualified_redemption_amount: parseDecimal(redQualAmt).toFixed(2),
        nonqualified_redemption_amount: parseDecimal(redNonQualAmt).toFixed(2),
        deposit_account: redDepositAcct,
        notes: redNotes.trim(),
      });
      await invalidateAllFarm();
      pushToast({
        tone: "ok",
        title: `Posted Co-op Equity Redemption (${redCoop.trim()})`,
        detail: `Cash received: ${formatMoney(parseDecimal(redQualAmt) + parseDecimal(redNonQualAmt))}.`,
      });
      setRedeemModalOpen(false);
    } catch (err) {
      reportApiError("Redeem co-op equity", err);
    } finally {
      setSubmitting(false);
    }
  };

  const handleRecordCccLoan = async (e: React.FormEvent) => {
    e.preventDefault();
    const bu = Math.max(0.01, parseDecimal(cccBushels));
    const rate = parseDecimal(cccRate);
    const principal = bu * rate;
    if (!isLiveServerConnected) {
      pushToast({ tone: "ok", title: `Recorded CCC Loan ${cccId} (preview)` });
      setCccModalOpen(false);
      return;
    }
    setSubmitting(true);
    try {
      await bomcadApi.recordAgCccLoan(activeTenant, {
        company: companyCode,
        loan_id: cccId.trim(),
        date: cccDate,
        maturity_date: cccMatDate,
        commodity: cccCommodity,
        crop_year: Number(cccCropYear) || new Date().getFullYear(),
        pledged_bushels: bu.toFixed(2),
        loan_rate_per_bushel: rate.toFixed(4),
        principal_amount: principal.toFixed(2),
        apr_percent: parseDecimal(cccApr).toFixed(3),
        tax_election: cccElection,
        enterprise_tag: cccEnterprise.trim() || undefined,
      });
      await invalidateAllFarm();
      pushToast({
        tone: "ok",
        title: `Posted USDA CCC Loan ${cccId} (${formatMoney(principal)})`,
        detail: `${bu.toLocaleString()} bu ${cccCommodity} @ ${parseDecimal(cccApr).toFixed(3)}% APR.`,
      });
      setCccModalOpen(false);
    } catch (err) {
      reportApiError("Record USDA CCC loan", err);
    } finally {
      setSubmitting(false);
    }
  };

  const handleSettleCccLoan = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!settleLoanTarget) return;
    if (!isLiveServerConnected) {
      pushToast({ tone: "ok", title: `Settled CCC Loan ${settleLoanTarget.loan_id} (preview)` });
      setSettleLoanTarget(null);
      return;
    }
    setSubmitting(true);
    try {
      await bomcadApi.settleAgCccLoan(activeTenant, {
        company: companyCode,
        settlement_id: settleId.trim(),
        loan_id: settleLoanTarget.loan_id,
        date: settleDate,
        settlement_kind: settleKind,
        principal_retired: parseDecimal(settlePrincipal).toFixed(2),
        cash_paid_or_received: parseDecimal(settleCash).toFixed(2),
        interest_paid: parseDecimal(settleInterest).toFixed(2),
        bank_account: settleBank,
        notes: settleNotes.trim(),
      });
      await invalidateAllFarm();
      pushToast({
        tone: "ok",
        title: `Settled CCC Loan ${settleLoanTarget.loan_id}`,
        detail: `${CCC_SETTLEMENT_LABELS[settleKind] ?? settleKind} posted to ledger.`,
      });
      setSettleLoanTarget(null);
    } catch (err) {
      reportApiError(`Settle CCC loan ${settleLoanTarget.loan_id}`, err);
    } finally {
      setSubmitting(false);
    }
  };

  const handleUpsertLease = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!leaseLandlordName.trim()) {
      pushToast({ tone: "warn", title: "Landlord name is required" });
      return;
    }
    if (!isLiveServerConnected) {
      pushToast({ tone: "ok", title: `Saved the ${leaseLandlordName.trim()} crop-share lease (preview)` });
      setLeaseModalOpen(false);
      return;
    }
    setSubmitting(true);
    try {
      await bomcadApi.upsertAgCropShareLease(activeTenant, {
        company: companyCode,
        lease_id: leaseId.trim(),
        landlord_id: landlordIdForName(leaseLandlordName),
        landlord_name: leaseLandlordName.trim(),
        field_tract: leaseTract.trim(),
        acres: parseDecimal(leaseAcres).toFixed(2),
        operator_share_pct: parseDecimal(leaseOpShare).toFixed(2),
        landlord_share_pct: parseDecimal(leaseLlShare).toFixed(2),
        share_input_expenses: leaseShareInputs,
        start_date: leaseStart,
        end_date: leaseEnd || undefined,
        notes: leaseNotes.trim(),
      });
      await invalidateAllFarm();
      pushToast({
        tone: "ok",
        title: `Saved the ${leaseLandlordName.trim()} crop-share lease`,
        detail: `${leaseLandlordName.trim()} (${leaseOpShare}/${leaseLlShare}) — 1099-MISC exempt (Form 4835).`,
      });
      setLeaseModalOpen(false);
    } catch (err) {
      reportApiError("Save crop-share lease", err);
    } finally {
      setSubmitting(false);
    }
  };

  const handleRecordCropShareSplit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!splitModalLease) return;
    if (!isLiveServerConnected) {
      pushToast({ tone: "ok", title: `Recorded the ${splitModalLease.landlord_name} crop-share split (preview)` });
      setSplitModalLease(null);
      return;
    }
    setSubmitting(true);
    try {
      await bomcadApi.recordAgCropShareSplit(activeTenant, {
        company: companyCode,
        split_id: splitId.trim(),
        lease_id: splitModalLease.lease_id,
        date: splitDate,
        entry_kind: splitKind,
        item_description: splitDesc.trim() || `${splitKind.replace("_", " ")} (${splitModalLease.field_tract})`,
        total_amount: parseDecimal(splitTotal).toFixed(2),
        operator_account:
          splitOpAcct.trim() ||
          (splitKind === "grain_sale" ? defaultCropRevenueAcct : defaultSharedInputAcct),
        settlement_account: splitSettleAcct,
        post_operator_share_to_ledger: splitPostGl,
        enterprise_tag: splitEnterprise.trim() || undefined,
      });
      await invalidateAllFarm();
      pushToast({
        tone: "ok",
        title: `Recorded Crop-Share Split (${splitModalLease.field_tract})`,
        detail: `Operator ${splitModalLease.operator_share_pct}% / Landlord ${splitModalLease.landlord_share_pct}% (Form 4835).`,
      });
      setSplitModalLease(null);
    } catch (err) {
      reportApiError("Record crop-share split", err);
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <div style={{ display: "flex", flexDirection: "column", gap: 14 }} data-testid="farm-registers-panel">
      <datalist id="farm-bin-names">
        {bins.map((b) => (
          <option key={b.bin_id} value={b.bin_id} />
        ))}
      </datalist>
      {/* Header & Section Selector */}
      <div className="card">
        <div className="card-header" style={{ flexWrap: "wrap", gap: 8 }}>
          <h2 className="card-title">
            <Sprout size={14} />
            <span>Farm Operations Registers (Schedule F &amp; Form 4835)</span>
          </h2>
          <div style={{ display: "flex", gap: 8, alignItems: "center", flexWrap: "wrap" }}>
            <TaxYearSelect
              value={taxYear}
              onChange={setTaxYear}
              ariaLabel="Farm registers tax year"
              testId="farm-registers-tax-year"
            />
          </div>
        </div>
        <div className="card-body" style={{ padding: "6px 12px" }}>
          <div
            className="subtabs"
            role="tablist"
            data-testid="farm-registers-tablist"
            style={{ flexWrap: "nowrap", overflowX: "auto", gap: 12, margin: 0 }}
          >
            <button
              type="button"
              role="tab"
              aria-selected={tab === "tickets"}
              className={`subtab${tab === "tickets" ? " active" : ""}`}
              style={{ fontSize: 12, padding: "6px 0 8px", gap: 4, flexShrink: 0 }}
              onClick={() => setTab("tickets")}
              data-testid="farm-tab-tickets"
            >
              <Truck size={12} />
              <span>Scale Tickets ({tickets.length})</span>
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={tab === "contracts"}
              className={`subtab${tab === "contracts" ? " active" : ""}`}
              style={{ fontSize: 12, padding: "6px 0 8px", gap: 4, flexShrink: 0 }}
              onClick={() => setTab("contracts")}
              data-testid="farm-tab-contracts"
            >
              <FileSpreadsheet size={12} />
              <span>Grain Contracts ({contracts.length})</span>
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={tab === "bins"}
              className={`subtab${tab === "bins" ? " active" : ""}`}
              style={{ fontSize: 12, padding: "6px 0 8px", gap: 4, flexShrink: 0 }}
              onClick={() => setTab("bins")}
              data-testid="farm-tab-bins"
            >
              <Warehouse size={12} />
              <span>On-Farm Bins ({bins.length})</span>
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={tab === "patronage"}
              className={`subtab${tab === "patronage" ? " active" : ""}`}
              style={{ fontSize: 12, padding: "6px 0 8px", gap: 4, flexShrink: 0 }}
              onClick={() => setTab("patronage")}
              data-testid="farm-tab-patronage"
            >
              <Scale size={12} />
              <span>1099-PATR &amp; Equity ({patronageList.length})</span>
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={tab === "ccc"}
              className={`subtab${tab === "ccc" ? " active" : ""}`}
              style={{ fontSize: 12, padding: "6px 0 8px", gap: 4, flexShrink: 0 }}
              onClick={() => setTab("ccc")}
              data-testid="farm-tab-ccc"
            >
              <Landmark size={12} />
              <span>USDA CCC Loans ({cccLoans.length})</span>
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={tab === "crop_share"}
              className={`subtab${tab === "crop_share" ? " active" : ""}`}
              style={{ fontSize: 12, padding: "6px 0 8px", gap: 4, flexShrink: 0 }}
              onClick={() => setTab("crop_share")}
              data-testid="farm-tab-crop-share"
            >
              <Handshake size={12} />
              <span>Crop-Share / Form 4835 ({leases.length})</span>
            </button>
          </div>
        </div>
      </div>

      {/* 1. Grain Scale Tickets Register */}
      {tab === "tickets" && (
        <div className="card" data-testid="farm-tickets-register">
          <div className="card-header">
            <h3 className="card-title">Grain Scale Tickets ({taxYear})</h3>
            <button
              type="button"
              className="btn btn-primary"
              onClick={() => {
                setTktId(`TKT-${todayIsoDate().replace(/-/g, "")}-${Math.floor(10 + Math.random() * 89)}`);
                setTktContractId("");
                setTktDeferredDate("");
                setTicketModalOpen(true);
              }}
              data-testid="farm-add-ticket-btn"
            >
              <Plus size={12} />
              <span>Record Scale Ticket</span>
            </button>
          </div>
          <div className="table-wrap">
            <table className="data-table stack-on-phone">
              <thead>
                <tr>
                  <th style={{ whiteSpace: "nowrap" }}>Date</th>
                  <th>Ticket #</th>
                  <th>Elevator / Buyer</th>
                  <th>Commodity &amp; Contract</th>
                  <th className="align-right">Net Bu</th>
                  <th className="align-right">$/Bu</th>
                  <th className="align-right">Deductions</th>
                  <th className="align-right">Net Check</th>
                </tr>
              </thead>
              <tbody>
                {tickets.length === 0 ? (
                  <tr>
                    <td colSpan={8} style={{ textAlign: "center", color: "var(--text-muted)", padding: 18 }}>
                      No grain scale tickets recorded for {taxYear}.
                    </td>
                  </tr>
                ) : (
                  tickets.map((t) => (
                    <tr
                      key={t.ticket_id}
                      style={{ cursor: "pointer" }}
                      onClick={() =>
                        inspect({
                          id: t.ticket_id,
                          kind: "Grain Scale Ticket",
                          area: "books",
                          title: `${t.elevator_name} — ${t.commodity}`,
                          status: {
                            label: t.is_deferred_payment ? `Deferred (${t.deferred_payment_date})` : "Settled",
                            tone: t.is_deferred_payment ? "amber" : "green",
                          },
                          deepLink: `bomcad://${activeTenant}/books/ag/tickets/${t.ticket_id}`,
                          sections: [
                            {
                              title: "Bushels & Settlement",
                              items: [
                                { label: "Gross Bushels", value: `${t.gross_bushels} bu`, mono: true },
                                { label: "Shrink", value: `${t.shrink_bushels} bu`, mono: true },
                                { label: "Net Bushels", value: `${t.net_bushels} bu`, mono: true },
                                { label: "Price / Bu", value: `$${t.price_per_bushel}`, mono: true },
                                { label: "Gross Proceeds", value: formatMoney(t.gross_proceeds), mono: true },
                                { label: "Drying / Storage", value: `${formatMoney(t.drying_charge)} / ${formatMoney(t.storage_charge)}`, mono: true },
                                { label: "Checkoff / Hauling / Other", value: `${formatMoney(t.checkoff_assessment)} / ${formatMoney(t.hauling_deduction)} / ${formatMoney(t.other_deductions)}`, mono: true },
                                { label: "Net Settlement", value: formatMoney(t.net_settlement_amount), mono: true },
                                ...(t.bin_id ? [{ label: "Source Bin", value: t.bin_id, mono: true }] : []),
                                ...(t.field_tract ? [{ label: "Field / Tract", value: t.field_tract }] : []),
                              ],
                            },
                          ],
                        })
                      }
                    >
                      <td className="mono" style={{ whiteSpace: "nowrap" }}>{t.date}</td>
                      <td data-label="Ticket #" className="mono" style={{ fontWeight: 650 }}>{t.ticket_id}</td>
                      <td data-label="Elevator / Buyer">
                        <div>{t.elevator_name}</div>
                        {(t.enterprise_tag || t.field_tract) && (
                          <div style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                            {[t.enterprise_tag, t.field_tract].filter(Boolean).join(" · ")}
                          </div>
                        )}
                      </td>
                      <td data-label="Commodity & Contract">
                        <span className="badge badge-neutral" style={{ textTransform: "capitalize" }}>
                          {t.commodity} ({t.crop_year})
                        </span>
                        {t.contract_id && (
                          <div className="mono" style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                            Ctr {t.contract_id}
                          </div>
                        )}
                        {t.is_deferred_payment && (
                          <span className="badge badge-amber" style={{ marginLeft: 4 }}>
                            Deferred {t.deferred_payment_date}
                          </span>
                        )}
                      </td>
                      <td data-label="Net Bu" className="align-right mono num">{t.net_bushels}</td>
                      <td data-label="$/Bu" className="align-right money">${t.price_per_bushel}</td>
                      <td data-label="Deductions" className="align-right money money-neg">
                        {parseDecimal(t.total_deductions) > 0 ? `-${formatMoney(t.total_deductions)}` : "$0.00"}
                      </td>
                      <td data-label="Net Check" className="align-right money" style={{ fontWeight: 700 }}>
                        {formatMoney(t.net_settlement_amount)}
                      </td>
                    </tr>
                  ))
                )}
              </tbody>
            </table>
          </div>
        </div>
      )}

      {/* 2. Deferred & Forward Grain Contracts */}
      {tab === "contracts" && (
        <div className="card" data-testid="farm-contracts-register">
          <div className="card-header">
            <h3 className="card-title">Deferred &amp; Forward Grain Contracts</h3>
            <button
              type="button"
              className="btn btn-primary"
              onClick={() => {
                setCtrId(`CTR-${todayIsoDate().replace(/-/g, "")}-${Math.floor(10 + Math.random() * 89)}`);
                setContractModalOpen(true);
              }}
              data-testid="farm-add-contract-btn"
            >
              <Plus size={12} />
              <span>Add Grain Contract</span>
            </button>
          </div>
          <div className="table-wrap">
            <table className="data-table stack-on-phone">
              <thead>
                <tr>
                  <th>Contract #</th>
                  <th>Buyer &amp; Commodity</th>
                  <th>Type</th>
                  <th className="align-right">Contracted Bu</th>
                  <th className="align-right">Remaining Bu</th>
                  <th className="align-right">Cash Price</th>
                  <th>Delivery / Pay Date</th>
                  <th className="align-right">Action</th>
                </tr>
              </thead>
              <tbody>
                {contracts.length === 0 ? (
                  <tr>
                    <td colSpan={8} style={{ textAlign: "center", color: "var(--text-muted)", padding: 18 }}>
                      No grain contracts recorded yet.
                    </td>
                  </tr>
                ) : (
                  contracts.map((c) => (
                    <tr key={c.contract_id}>
                      <td className="mono" style={{ fontWeight: 650 }}>{c.contract_id}</td>
                      <td data-label="Buyer & Commodity">
                        <div style={{ fontWeight: 550 }}>{c.buyer_name}</div>
                        <div style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)", textTransform: "capitalize" }}>
                          {c.commodity} ({c.crop_year})
                        </div>
                      </td>
                      <td data-label="Type">
                        <span className="badge badge-teal">
                          {CONTRACT_KIND_LABELS[c.contract_kind] ?? c.contract_kind}
                        </span>
                      </td>
                      <td data-label="Contracted Bu" className="align-right mono num">{c.contracted_bushels}</td>
                      <td data-label="Remaining Bu" className="align-right mono num" style={{ fontWeight: 650 }}>
                        {c.remaining_bushels}
                      </td>
                      <td data-label="Cash Price" className="align-right money">
                        {c.cash_price ? `$${c.cash_price}` : c.futures_price ? `Fut $${c.futures_price}` : "—"}
                      </td>
                      <td data-label="Delivery / Pay Date" className="mono" style={{ fontSize: "var(--text-xs)" }}>
                        <div>{c.delivery_start} → {c.delivery_end}</div>
                        {c.deferred_payment_date && (
                          <div style={{ color: "var(--status-orange)" }}>
                            Pay {c.deferred_payment_date} (IRC § 453)
                          </div>
                        )}
                      </td>
                      <td className="align-right">
                        <div style={{ display: "inline-flex", gap: 6, flexWrap: "wrap", justifyContent: "flex-end" }}>
                          <button
                            type="button"
                            className="btn btn-primary"
                            onClick={() => openDeliverAgainstContract(c)}
                            data-testid={`deliver-contract-${c.contract_id}`}
                          >
                            <Truck size={12} />
                            <span>Deliver</span>
                          </button>
                          {(isDeferredGrainContractKind(c.contract_kind) ||
                            Boolean(c.deferred_payment_date)) && (
                            <button
                              type="button"
                              className="btn"
                              onClick={() => openRecordDeferredPayment(c)}
                              data-testid={`record-deferred-payment-${c.contract_id}`}
                            >
                              <span>Record Deferred Payment</span>
                            </button>
                          )}
                        </div>
                      </td>
                    </tr>
                  ))
                )}
              </tbody>
            </table>
          </div>
        </div>
      )}

      {/* 3. On-Farm Grain Bins */}
      {tab === "bins" && (
        <div className="card" data-testid="farm-bins-register">
          <div className="card-header">
            <h3 className="card-title">On-Farm Grain Bin Inventory</h3>
            <button
              type="button"
              className="btn btn-primary"
              onClick={() => {
                setBinDepId(`BINDEP-${todayIsoDate().replace(/-/g, "")}-${Math.floor(10 + Math.random() * 89)}`);
                setBinDepositOpen(true);
              }}
              data-testid="farm-deposit-bin-btn"
            >
              <Plus size={12} />
              <span>Deposit Harvest to Bin</span>
            </button>
          </div>
          <div className="table-wrap">
            <table className="data-table stack-on-phone">
              <thead>
                <tr>
                  <th>Bin</th>
                  <th>Commodity</th>
                  <th>Crop Year</th>
                  <th className="align-right">Deposited Bu</th>
                  <th className="align-right">Sold / Hauled Bu</th>
                  <th className="align-right">On-Hand Bu</th>
                  <th className="align-right">Avg Moisture</th>
                  <th className="align-right">Action</th>
                </tr>
              </thead>
              <tbody>
                {bins.length === 0 ? (
                  <tr>
                    <td colSpan={8} style={{ textAlign: "center", color: "var(--text-muted)", padding: 18 }}>
                      No grain bins tracked yet — record a harvest deposit to start tracking on-hand bushels.
                    </td>
                  </tr>
                ) : (
                  bins.map((b) => (
                    <tr key={`${b.bin_id}-${b.commodity}-${b.crop_year}`}>
                      <td className="mono" style={{ fontWeight: 650 }}>{b.bin_id}</td>
                      <td data-label="Commodity" style={{ textTransform: "capitalize" }}>{b.commodity}</td>
                      <td data-label="Crop Year" className="mono">{b.crop_year}</td>
                      <td data-label="Deposited Bu" className="align-right mono num">{b.total_deposited_bushels}</td>
                      <td data-label="Sold / Hauled Bu" className="align-right mono num">{b.total_sold_bushels}</td>
                      <td data-label="On-Hand Bu" className="align-right mono num" style={{ fontWeight: 700 }}>
                        {b.on_hand_bushels} bu
                      </td>
                      <td data-label="Avg Moisture" className="align-right mono">
                        {b.weighted_moisture_pct ? `${b.weighted_moisture_pct}%` : "—"}
                      </td>
                      <td className="align-right">
                        <button
                          type="button"
                          className="btn btn-primary"
                          onClick={() => openHaulFromBin(b)}
                          data-testid={`haul-from-bin-${b.bin_id}`}
                        >
                          <Truck size={12} />
                          <span>Haul / Sell from Bin</span>
                        </button>
                      </td>
                    </tr>
                  ))
                )}
              </tbody>
            </table>
          </div>
        </div>
      )}

      {/* 4. 1099-PATR & Co-op Equity Redemptions */}
      {tab === "patronage" && (
        <div style={{ display: "flex", flexDirection: "column", gap: 14 }} data-testid="farm-patronage-register">
          <div className="card">
            <div className="card-header" style={{ flexWrap: "wrap", gap: 8 }}>
              <h3 className="card-title">1099-PATR Co-op Patronage Dividends ({taxYear})</h3>
              <div style={{ display: "flex", gap: 6 }}>
                <button
                  type="button"
                  className="btn"
                  onClick={() => {
                    setRedId(`RED-${todayIsoDate().replace(/-/g, "")}-${Math.floor(10 + Math.random() * 89)}`);
                    setRedeemModalOpen(true);
                  }}
                  data-testid="farm-redeem-equity-btn"
                >
                  <CheckCircle2 size={12} />
                  <span>Redeem Co-op Equity</span>
                </button>
                <button
                  type="button"
                  className="btn btn-primary"
                  onClick={() => {
                    setPatrId(`PATR-${todayIsoDate().replace(/-/g, "")}-${Math.floor(10 + Math.random() * 89)}`);
                    setPatronageModalOpen(true);
                  }}
                  data-testid="farm-add-patronage-btn"
                >
                  <Plus size={12} />
                  <span>Record 1099-PATR</span>
                </button>
              </div>
            </div>
            <div className="table-wrap">
              <table className="data-table stack-on-phone">
                <thead>
                  <tr>
                    <th style={{ whiteSpace: "nowrap" }}>Date</th>
                    <th>Cooperative</th>
                    <th className="align-right">Cash Paid</th>
                    <th className="align-right">Qualified Equity</th>
                    <th className="align-right">Nonqualified (Box 5)</th>
                    <th className="align-right">Taxable Income</th>
                    <th className="align-right">§199A(g) DPAD</th>
                  </tr>
                </thead>
                <tbody>
                  {patronageList.length === 0 ? (
                    <tr>
                      <td colSpan={7} style={{ textAlign: "center", color: "var(--text-muted)", padding: 18 }}>
                        No 1099-PATR dividends recorded for {taxYear}.
                      </td>
                    </tr>
                  ) : (
                    patronageList.map((p) => (
                      <tr key={p.dividend_id}>
                        <td className="mono" style={{ whiteSpace: "nowrap" }}>{p.date}</td>
                        <td data-label="Cooperative">
                          <div style={{ fontWeight: 550 }}>{p.coop_name}</div>
                          <div className="mono" style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                            {p.dividend_id}
                          </div>
                        </td>
                        <td data-label="Cash Paid" className="align-right money">{formatMoney(p.cash_amount)}</td>
                        <td data-label="Qualified Equity" className="align-right money">{formatMoney(p.qualified_retained_equity)}</td>
                        <td data-label="Nonqualified (Box 5)" className="align-right money">{formatMoney(p.nonqualified_retained_equity)}</td>
                        <td data-label="Taxable Income" className="align-right money" style={{ fontWeight: 700 }}>
                          {formatMoney(p.taxable_patronage_income)}
                        </td>
                        <td data-label="§199A(g) DPAD" className="align-right money">{formatMoney(p.section_199a_g_dpad)}</td>
                      </tr>
                    ))
                  )}
                </tbody>
              </table>
            </div>
          </div>

          {redemptions.length > 0 && (
            <div className="card">
              <div className="card-header">
                <h3 className="card-title">Co-op Retained Equity Redemptions ({redemptions.length})</h3>
              </div>
              <div className="table-wrap">
                <table className="data-table stack-on-phone">
                  <thead>
                    <tr>
                      <th style={{ whiteSpace: "nowrap" }}>Date</th>
                      <th>Cooperative</th>
                      <th className="align-right">Qualified Redeemed</th>
                      <th className="align-right">Nonqualified Redeemed</th>
                      <th className="align-right">Total Cash Received</th>
                    </tr>
                  </thead>
                  <tbody>
                    {redemptions.map((r) => (
                      <tr key={r.redemption_id}>
                        <td className="mono" style={{ whiteSpace: "nowrap" }}>{r.date}</td>
                        <td data-label="Cooperative">{r.coop_name}</td>
                        <td data-label="Qualified Redeemed" className="align-right money">{formatMoney(r.qualified_redemption_amount)}</td>
                        <td data-label="Nonqualified Redeemed" className="align-right money">{formatMoney(r.nonqualified_redemption_amount)}</td>
                        <td data-label="Total Cash Received" className="align-right money" style={{ fontWeight: 700 }}>
                          {formatMoney(r.total_cash_received)}
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            </div>
          )}
        </div>
      )}

      {/* 5. USDA CCC Commodity Loans & Settlements */}
      {tab === "ccc" && (
        <div style={{ display: "flex", flexDirection: "column", gap: 14 }} data-testid="farm-ccc-register">
          <div className="card">
            <div className="card-header">
              <h3 className="card-title">USDA FSA / CCC Commodity Loans</h3>
              <button
                type="button"
                className="btn btn-primary"
                onClick={() => {
                  setCccId(`CCC-${todayIsoDate().replace(/-/g, "")}-${Math.floor(10 + Math.random() * 89)}`);
                  setCccModalOpen(true);
                }}
                data-testid="farm-add-ccc-btn"
              >
                <Plus size={12} />
                <span>Record CCC Loan</span>
              </button>
            </div>
            <div className="table-wrap">
              <table className="data-table stack-on-phone">
                <thead>
                  <tr>
                    <th>Loan #</th>
                    <th>Commodity</th>
                    <th className="align-right">Pledged Bu</th>
                    <th className="align-right">APR</th>
                    <th>Tax Election</th>
                    <th className="align-right">Remaining Principal</th>
                    <th>Maturity</th>
                    <th className="align-right">Action</th>
                  </tr>
                </thead>
                <tbody>
                  {cccLoans.length === 0 ? (
                    <tr>
                      <td colSpan={8} style={{ textAlign: "center", color: "var(--text-muted)", padding: 18 }}>
                        No USDA CCC loans recorded yet.
                      </td>
                    </tr>
                  ) : (
                    cccLoans.map((l) => (
                      <tr key={l.loan_id}>
                        <td className="mono" style={{ fontWeight: 650 }}>{l.loan_id}</td>
                        <td data-label="Commodity" style={{ textTransform: "capitalize" }}>
                          {l.commodity} ({l.crop_year})
                        </td>
                        <td data-label="Pledged Bu" className="align-right mono num">{l.pledged_bushels}</td>
                        <td data-label="APR" className="align-right mono">{l.apr_percent}%</td>
                        <td data-label="Tax Election">
                          <span className="badge badge-neutral">
                            {l.tax_election.includes("77") ? "IRC §77 Income" : "Balance Sheet (2500)"}
                          </span>
                        </td>
                        <td data-label="Remaining Principal" className="align-right money" style={{ fontWeight: 700 }}>
                          {formatMoney(l.remaining_principal)}
                        </td>
                        <td data-label="Maturity" className="mono" style={{ whiteSpace: "nowrap" }}>{l.maturity_date}</td>
                        <td className="align-right">
                          {l.status === "active" ||
                          (!l.status && parseDecimal(l.remaining_principal) > 0) ? (
                            <button
                              type="button"
                              className="btn btn-primary"
                              onClick={() => openSettleCccLoan(l)}
                              data-testid={`settle-ccc-${l.loan_id}`}
                            >
                              Settle / MLG / LDP
                            </button>
                          ) : (
                            <span className="badge badge-green">Settled</span>
                          )}
                        </td>
                      </tr>
                    ))
                  )}
                </tbody>
              </table>
            </div>
          </div>

          {cccSettlements.length > 0 && (
            <div className="card">
              <div className="card-header">
                <h3 className="card-title">CCC Loan Settlements &amp; Marketing Loan Gains ({cccSettlements.length})</h3>
              </div>
              <div className="table-wrap">
                <table className="data-table stack-on-phone">
                  <thead>
                    <tr>
                      <th style={{ whiteSpace: "nowrap" }}>Date</th>
                      <th>Loan #</th>
                      <th>Settlement Type</th>
                      <th className="align-right">Principal Retired</th>
                      <th className="align-right">Cash</th>
                      <th className="align-right">Interest</th>
                      <th className="align-right">Marketing Loan Gain</th>
                    </tr>
                  </thead>
                  <tbody>
                    {cccSettlements.map((s) => (
                      <tr key={s.settlement_id}>
                        <td className="mono" style={{ whiteSpace: "nowrap" }}>{s.date}</td>
                        <td data-label="Loan #" className="mono">{s.loan_id}</td>
                        <td data-label="Settlement Type">{CCC_SETTLEMENT_LABELS[s.settlement_kind] ?? s.settlement_kind}</td>
                        <td data-label="Principal Retired" className="align-right money">{formatMoney(s.principal_retired)}</td>
                        <td data-label="Cash" className="align-right money">{formatMoney(s.cash_amount)}</td>
                        <td data-label="Interest" className="align-right money">{formatMoney(s.interest_paid)}</td>
                        <td data-label="Marketing Loan Gain" className="align-right money money-pos" style={{ fontWeight: 700 }}>
                          {formatMoney(s.marketing_loan_gain)}
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            </div>
          )}
        </div>
      )}

      {/* 6. 50/50 Crop-Share Leases & Form 4835 */}
      {tab === "crop_share" && (
        <div style={{ display: "flex", flexDirection: "column", gap: 14 }} data-testid="farm-crop-share-register">
          <div className="card">
            <div className="card-header">
              <h3 className="card-title">Crop-Share Leases &amp; Landlord Form 4835 Statements</h3>
              <button
                type="button"
                className="btn btn-primary"
                onClick={() => {
                  setLeaseId(`CSL-${taxYear}-${Math.floor(10 + Math.random() * 89)}`);
                  setLeaseModalOpen(true);
                }}
                data-testid="farm-add-lease-btn"
              >
                <Plus size={12} />
                <span>Add Crop-Share Lease</span>
              </button>
            </div>
            <div className="table-wrap">
              <table className="data-table stack-on-phone">
                <thead>
                  <tr>
                    <th>Lease &amp; Tract</th>
                    <th>Landlord</th>
                    <th>Split (Op / LL)</th>
                    <th>1099-MISC Status</th>
                    <th className="align-right">Landlord Net (4835)</th>
                    <th className="align-right">Action</th>
                  </tr>
                </thead>
                <tbody>
                  {leases.length === 0 ? (
                    <tr>
                      <td colSpan={6} style={{ textAlign: "center", color: "var(--text-muted)", padding: 18 }}>
                        No crop-share leases set up yet — add a 50/50 or 60/40 crop-share lease to track landlord splits and Form 4835 statements.
                      </td>
                    </tr>
                  ) : (
                    leases.map((lease) => {
                      const summary = landlordSummaries.find((s) => s.lease.lease_id === lease.lease_id);
                      return (
                        <tr key={lease.lease_id}>
                          <td>
                            <div style={{ fontWeight: 600 }}>{lease.field_tract}</div>
                            <div className="mono" style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                              {lease.lease_id} · {lease.acres} ac
                            </div>
                          </td>
                          <td data-label="Landlord">{lease.landlord_name}</td>
                          <td data-label="Split (Op / LL)" className="mono">
                            {lease.operator_share_pct}% / {lease.landlord_share_pct}%
                          </td>
                          <td data-label="1099-MISC Status">
                            <span
                              className="badge badge-green"
                              title="Crop-share rent paid in crop proceeds is exempt from Form 1099-MISC; landlord reports on IRS Form 4835."
                              data-testid={`crop-share-exempt-badge-${lease.lease_id}`}
                            >
                              1099-MISC Exempt · {lease.tax_reporting_form || "Form 4835"}
                            </span>
                          </td>
                          <td data-label="Landlord Net (4835)" className="align-right money" style={{ fontWeight: 700 }}>
                            {summary ? formatMoney(summary.landlord_net_form_4835_income) : "$0.00"}
                          </td>
                          <td className="align-right">
                            <button
                              type="button"
                              className="btn btn-primary"
                              onClick={() => {
                                setSplitModalLease(lease);
                                setSplitId(`CSS-${todayIsoDate().replace(/-/g, "")}-${Math.floor(10 + Math.random() * 89)}`);
                                setSplitKind("grain_sale");
                                setSplitOpAcct(defaultCropRevenueAcct);
                                setSplitDesc("");
                              }}
                              data-testid={`record-crop-split-${lease.lease_id}`}
                            >
                              <Plus size={12} />
                              <span>Record Split</span>
                            </button>
                          </td>
                        </tr>
                      );
                    })
                  )}
                </tbody>
              </table>
            </div>
          </div>

          {splits.length > 0 && (
            <div className="card">
              <div className="card-header">
                <h3 className="card-title">Crop-Share Split Activity ({taxYear})</h3>
              </div>
              <div className="table-wrap">
                <table className="data-table stack-on-phone">
                  <thead>
                    <tr>
                      <th style={{ whiteSpace: "nowrap" }}>Date</th>
                      <th>Tract / Landlord</th>
                      <th>Kind &amp; Description</th>
                      <th className="align-right">Total</th>
                      <th className="align-right">Operator Share</th>
                      <th className="align-right">Landlord Share (4835)</th>
                    </tr>
                  </thead>
                  <tbody>
                    {splits.map((sp) => (
                      <tr key={sp.split_id}>
                        <td className="mono" style={{ whiteSpace: "nowrap" }}>{sp.date}</td>
                        <td data-label="Tract / Landlord">
                          <div>{sp.field_tract}</div>
                          <div style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                            {sp.landlord_name}
                          </div>
                        </td>
                        <td data-label="Kind & Description">
                          <span className="badge badge-neutral" style={{ marginRight: 6 }}>
                            {sp.entry_kind === "grain_sale" ? "Grain Sale" : "Shared Input"}
                          </span>
                          {sp.item_description}
                        </td>
                        <td data-label="Total" className="align-right money">{formatMoney(sp.total_amount)}</td>
                        <td data-label="Operator Share" className="align-right money">{formatMoney(sp.operator_amount)}</td>
                        <td data-label="Landlord Share (4835)" className="align-right money" style={{ fontWeight: 650 }}>
                          {formatMoney(sp.landlord_amount)}
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            </div>
          )}
        </div>
      )}

      {/* Modal 1: Record Scale Ticket */}
      <DrawerModal
        open={ticketModalOpen}
        onClose={() => setTicketModalOpen(false)}
        title="Record Grain Scale Ticket"
        subtitle="Tracks gross/shrink/net bushels, elevator deductions, optional contract delivery, and deferred payment date."
        width="lg"
        testId="farm-ticket-modal"
        footer={
          <>
            <button type="button" className="btn" onClick={() => setTicketModalOpen(false)}>Cancel</button>
            <button type="submit" form="farm-ticket-form" className="btn btn-primary" disabled={submitting}>
              {submitting ? "Posting…" : "Post Scale Ticket"}
            </button>
          </>
        }
      >
        <form id="farm-ticket-form" onSubmit={(e) => void handleRecordTicket(e)} style={{ display: "flex", flexDirection: "column", gap: 10 }}>
          <div className="form-grid">
            <div className="field">
              <label htmlFor="ft-id">Ticket #</label>
              <input id="ft-id" className="input mono" value={tktId} onChange={(e) => setTktId(e.target.value)} required />
            </div>
            <div className="field">
              <label htmlFor="ft-date">Delivery Date</label>
              <input id="ft-date" type="date" className="input mono" value={tktDate} onChange={(e) => setTktDate(e.target.value)} required />
            </div>
            <div className="field">
              <label htmlFor="ft-elev">Elevator / Buyer</label>
              <input id="ft-elev" className="input" value={tktElevator} onChange={(e) => setTktElevator(e.target.value)} required />
            </div>
            <div className="field">
              <label htmlFor="ft-comm">Commodity</label>
              <select id="ft-comm" className="select" value={tktCommodity} onChange={(e) => setTktCommodity(e.target.value)}>
                <option value="corn">No. 2 Yellow Corn</option>
                <option value="soybeans">Soybeans</option>
                <option value="wheat">Winter Wheat</option>
                <option value="sorghum">Grain Sorghum</option>
              </select>
            </div>
          </div>
          <div className="form-grid">
            <div className="field">
              <label htmlFor="ft-gross">Gross Bushels</label>
              <input id="ft-gross" className="input mono num" value={tktGrossBu} onChange={(e) => setTktGrossBu(e.target.value)} />
            </div>
            <div className="field">
              <label htmlFor="ft-moist">Moisture %</label>
              <input id="ft-moist" className="input mono num" value={tktMoisture} onChange={(e) => setTktMoisture(e.target.value)} />
            </div>
            <div className="field">
              <label htmlFor="ft-shrink">Shrink Bushels</label>
              <input id="ft-shrink" className="input mono num" value={tktShrinkBu} onChange={(e) => setTktShrinkBu(e.target.value)} />
            </div>
            <div className="field">
              <label htmlFor="ft-price">Price / Bu ($)</label>
              <input id="ft-price" className="input mono num" value={tktPrice} onChange={(e) => setTktPrice(e.target.value)} />
            </div>
          </div>
          <div className="form-grid">
            <div className="field">
              <label htmlFor="ft-dry">Drying ($)</label>
              <input id="ft-dry" className="input mono num" value={tktDrying} onChange={(e) => setTktDrying(e.target.value)} />
            </div>
            <div className="field">
              <label htmlFor="ft-stor">Storage Charge ($)</label>
              <input id="ft-stor" className="input mono num" value={tktStorage} onChange={(e) => setTktStorage(e.target.value)} />
            </div>
            <div className="field">
              <label htmlFor="ft-chk">Checkoff ($)</label>
              <input id="ft-chk" className="input mono num" value={tktCheckoff} onChange={(e) => setTktCheckoff(e.target.value)} />
            </div>
            <div className="field">
              <label htmlFor="ft-haul">Hauling ($)</label>
              <input id="ft-haul" className="input mono num" value={tktHauling} onChange={(e) => setTktHauling(e.target.value)} />
            </div>
            <div className="field">
              <label htmlFor="ft-oth">Other Deductions ($)</label>
              <input id="ft-oth" className="input mono num" value={tktOtherDed} onChange={(e) => setTktOtherDed(e.target.value)} />
            </div>
          </div>
          <div className="form-grid">
            <div className="field">
              <label htmlFor="ft-ctr">Delivered on contract (optional)</label>
              <SearchSelect
                id="ft-ctr"
                value={tktContractId}
                onChange={setTktContractId}
                options={contracts.map((c) => ({
                  value: c.contract_id,
                  label: c.buyer_name,
                  detail: `Contract ${c.contract_id} · ${c.commodity} ${c.crop_year}`,
                  aside: `${parseDecimal(c.remaining_bushels || c.contracted_bushels).toLocaleString("en-US")} bu open`,
                }))}
                placeholder="Search by buyer or contract…"
                emptyText="No grain contracts yet"
                testId="ticket-contract-choice"
              />
            </div>
            <div className="field">
              <label htmlFor="ft-bin">Hauled from bin (optional)</label>
              <input id="ft-bin" className="input mono" list="farm-bin-names" placeholder="e.g. BIN-SOUTH-01" value={tktBinId} onChange={(e) => setTktBinId(e.target.value)} />
            </div>
            <div className="field">
              <label htmlFor="ft-def">Deferred Payment Date (Optional)</label>
              <input id="ft-def" type="date" className="input mono" value={tktDeferredDate} onChange={(e) => setTktDeferredDate(e.target.value)} />
            </div>
            <div className="field">
              <label htmlFor="ft-dep">Deposit Into Account</label>
              <select id="ft-dep" className="select mono" value={tktDepositAcct} onChange={(e) => setTktDepositAcct(e.target.value)}>
                <option value="1100">1100 — Operating Checking</option>
                <option value="1120">1120 — Undeposited Funds</option>
                <option value="1200">1200 — Accounts Receivable</option>
              </select>
            </div>
          </div>
          <div className="form-grid">
            <div className="field">
              <label htmlFor="ft-ent">Enterprise</label>
              <input id="ft-ent" className="input" value={tktEnterprise} onChange={(e) => setTktEnterprise(e.target.value)} />
            </div>
            <div className="field">
              <label htmlFor="ft-tract">Field / Tract (Optional)</label>
              <input id="ft-tract" className="input" placeholder="e.g. North 80" value={tktFieldTract} onChange={(e) => setTktFieldTract(e.target.value)} />
            </div>
            <div className="field">
              <label htmlFor="ft-cyr">Crop Year</label>
              <input id="ft-cyr" type="number" className="input mono" value={tktCropYear} onChange={(e) => setTktCropYear(e.target.value)} />
            </div>
          </div>
          <div className="field">
            <label htmlFor="ft-notes">Notes</label>
            <input id="ft-notes" className="input" value={tktNotes} onChange={(e) => setTktNotes(e.target.value)} />
          </div>
        </form>
      </DrawerModal>

      {/* Modal 2: Grain Contract */}
      <DrawerModal
        open={contractModalOpen}
        onClose={() => setContractModalOpen(false)}
        title="Add / Update Grain Marketing Contract"
        subtitle="Supports IRC § 453 deferred payment (installment sale), cash forward, basis, and hedge-to-arrive contracts."
        width="md"
        testId="farm-contract-modal"
        footer={
          <>
            <button type="button" className="btn" onClick={() => setContractModalOpen(false)}>Cancel</button>
            <button type="submit" form="farm-contract-form" className="btn btn-primary" disabled={submitting}>
              {submitting ? "Saving…" : "Save Contract"}
            </button>
          </>
        }
      >
        <form id="farm-contract-form" onSubmit={(e) => void handleUpsertContract(e)} style={{ display: "flex", flexDirection: "column", gap: 10 }}>
          <div className="form-grid">
            <div className="field">
              <label htmlFor="fc-id">Contract #</label>
              <input id="fc-id" className="input mono" value={ctrId} onChange={(e) => setCtrId(e.target.value)} required />
            </div>
            <div className="field">
              <label htmlFor="fc-buyer">Buyer / Elevator</label>
              <input id="fc-buyer" className="input" value={ctrBuyer} onChange={(e) => setCtrBuyer(e.target.value)} required />
            </div>
            <div className="field">
              <label htmlFor="fc-kind">Contract Type</label>
              <select id="fc-kind" className="select" value={ctrKind} onChange={(e) => setCtrKind(e.target.value as AgGrainContractKind)}>
                <option value="deferred_payment_sec453">Deferred Payment (IRC § 453)</option>
                <option value="cash_forward">Cash Forward</option>
                <option value="basis">Basis Contract</option>
                <option value="hedge_to_arrive">Hedge-to-Arrive (HTA)</option>
              </select>
            </div>
            <div className="field">
              <label htmlFor="fc-comm">Commodity</label>
              <select id="fc-comm" className="select" value={ctrCommodity} onChange={(e) => setCtrCommodity(e.target.value)}>
                <option value="corn">No. 2 Yellow Corn</option>
                <option value="soybeans">Soybeans</option>
                <option value="wheat">Winter Wheat</option>
                <option value="sorghum">Grain Sorghum</option>
              </select>
            </div>
          </div>
          <div className="form-grid">
            <div className="field">
              <label htmlFor="fc-bu">Contracted Bushels</label>
              <input id="fc-bu" className="input mono num" value={ctrBushels} onChange={(e) => setCtrBushels(e.target.value)} required />
            </div>
            <div className="field">
              <label htmlFor="fc-cash">Cash Price / Bu ($)</label>
              <input id="fc-cash" className="input mono num" value={ctrCashPrice} onChange={(e) => setCtrCashPrice(e.target.value)} />
            </div>
            <div className="field">
              <label htmlFor="fc-fut">Futures Price (Optional)</label>
              <input id="fc-fut" className="input mono num" value={ctrFutures} onChange={(e) => setCtrFutures(e.target.value)} />
            </div>
            <div className="field">
              <label htmlFor="fc-basis">Basis (Optional)</label>
              <input id="fc-basis" className="input mono num" placeholder="-0.25" value={ctrBasis} onChange={(e) => setCtrBasis(e.target.value)} />
            </div>
          </div>
          <div className="form-grid">
            <div className="field">
              <label htmlFor="fc-start">Delivery Window Start</label>
              <input id="fc-start" type="date" className="input mono" value={ctrDeliveryStart} onChange={(e) => setCtrDeliveryStart(e.target.value)} />
            </div>
            <div className="field">
              <label htmlFor="fc-end">Delivery Window End</label>
              <input id="fc-end" type="date" className="input mono" value={ctrDeliveryEnd} onChange={(e) => setCtrDeliveryEnd(e.target.value)} />
            </div>
            <div className="field">
              <label htmlFor="fc-def">Deferred Payment Date (IRC § 453)</label>
              <input id="fc-def" type="date" className="input mono" value={ctrDeferredDate} onChange={(e) => setCtrDeferredDate(e.target.value)} />
            </div>
            <div className="field">
              <label htmlFor="fc-cyr">Crop Year</label>
              <input id="fc-cyr" type="number" className="input mono" value={ctrCropYear} onChange={(e) => setCtrCropYear(e.target.value)} />
            </div>
          </div>
          <div className="form-grid">
            <div className="field">
              <label htmlFor="fc-ent">Enterprise</label>
              <input id="fc-ent" className="input" value={ctrEnterprise} onChange={(e) => setCtrEnterprise(e.target.value)} />
            </div>
            <div className="field">
              <label htmlFor="fc-notes">Notes</label>
              <input id="fc-notes" className="input" value={ctrNotes} onChange={(e) => setCtrNotes(e.target.value)} />
            </div>
          </div>
        </form>
      </DrawerModal>

      {/* Modal 3: On-Farm Bin Deposit */}
      <DrawerModal
        open={binDepositOpen}
        onClose={() => setBinDepositOpen(false)}
        title="Deposit Harvest to On-Farm Grain Bin"
        width="md"
        testId="farm-bin-deposit-modal"
        footer={
          <>
            <button type="button" className="btn" onClick={() => setBinDepositOpen(false)}>Cancel</button>
            <button type="submit" form="farm-bin-form" className="btn btn-primary" disabled={submitting}>
              {submitting ? "Saving…" : "Record Bin Deposit"}
            </button>
          </>
        }
      >
        <form id="farm-bin-form" onSubmit={(e) => void handleDepositBin(e)} style={{ display: "flex", flexDirection: "column", gap: 10 }}>
          <div className="form-grid">
            <div className="field">
              <label htmlFor="fb-date">Harvest Date</label>
              <input id="fb-date" type="date" className="input mono" value={binDepDate} onChange={(e) => setBinDepDate(e.target.value)} required />
            </div>
            <div className="field">
              <label htmlFor="fb-bin">Bin</label>
              <input id="fb-bin" className="input mono" list="farm-bin-names" value={binDepBinId} onChange={(e) => setBinDepBinId(e.target.value)} required />
            </div>
            <div className="field">
              <label htmlFor="fb-comm">Commodity</label>
              <select id="fb-comm" className="select" value={binDepCommodity} onChange={(e) => setBinDepCommodity(e.target.value)}>
                <option value="corn">No. 2 Yellow Corn</option>
                <option value="soybeans">Soybeans</option>
                <option value="wheat">Winter Wheat</option>
                <option value="sorghum">Grain Sorghum</option>
              </select>
            </div>
          </div>
          <div className="form-grid">
            <div className="field">
              <label htmlFor="fb-gross">Gross Bushels</label>
              <input id="fb-gross" className="input mono num" value={binDepGrossBu} onChange={(e) => setBinDepGrossBu(e.target.value)} required />
            </div>
            <div className="field">
              <label htmlFor="fb-moist">Moisture %</label>
              <input id="fb-moist" className="input mono num" value={binDepMoisture} onChange={(e) => setBinDepMoisture(e.target.value)} />
            </div>
            <div className="field">
              <label htmlFor="fb-shrink">Shrink Bushels</label>
              <input id="fb-shrink" className="input mono num" value={binDepShrinkBu} onChange={(e) => setBinDepShrinkBu(e.target.value)} />
            </div>
            <div className="field">
              <label htmlFor="fb-cyr">Crop Year</label>
              <input id="fb-cyr" type="number" className="input mono" value={binDepCropYear} onChange={(e) => setBinDepCropYear(e.target.value)} />
            </div>
          </div>
          <div className="form-grid">
            <div className="field">
              <label htmlFor="fb-field">Field / Tract</label>
              <input id="fb-field" className="input" value={binDepField} onChange={(e) => setBinDepField(e.target.value)} />
            </div>
            <div className="field">
              <label htmlFor="fb-ent">Enterprise</label>
              <input id="fb-ent" className="input" value={binDepEnterprise} onChange={(e) => setBinDepEnterprise(e.target.value)} />
            </div>
          </div>
        </form>
      </DrawerModal>

      {/* Modal 4a: Record 1099-PATR */}
      <DrawerModal
        open={patronageModalOpen}
        onClose={() => setPatronageModalOpen(false)}
        title="Record 1099-PATR Co-op Patronage Dividend"
        subtitle="Includes Cash, Qualified Retained Equity, Box 5 Nonqualified Retained Equity, and §199A(g) DPAD."
        width="md"
        testId="farm-patronage-modal"
        footer={
          <>
            <button type="button" className="btn" onClick={() => setPatronageModalOpen(false)}>Cancel</button>
            <button type="submit" form="farm-patr-form" className="btn btn-primary" disabled={submitting}>
              {submitting ? "Posting…" : "Post 1099-PATR"}
            </button>
          </>
        }
      >
        <form id="farm-patr-form" onSubmit={(e) => void handleRecordPatronage(e)} style={{ display: "flex", flexDirection: "column", gap: 10 }}>
          <div className="form-grid">
            <div className="field">
              <label htmlFor="fp-date">Date</label>
              <input id="fp-date" type="date" className="input mono" value={patrDate} onChange={(e) => setPatrDate(e.target.value)} required />
            </div>
            <div className="field">
              <label htmlFor="fp-coop">Cooperative Name</label>
              <input id="fp-coop" className="input" value={patrCoop} onChange={(e) => setPatrCoop(e.target.value)} required />
            </div>
            <div className="field">
              <label htmlFor="fp-tin">Co-op TIN (Optional)</label>
              <input id="fp-tin" className="input mono" value={patrTin} onChange={(e) => setPatrTin(e.target.value)} />
            </div>
          </div>
          <div className="form-grid">
            <div className="field">
              <label htmlFor="fp-cash">Cash Patronage ($)</label>
              <input id="fp-cash" className="input mono num" value={patrCash} onChange={(e) => setPatrCash(e.target.value)} />
            </div>
            <div className="field">
              <label htmlFor="fp-qual">Qualified Retained Equity ($)</label>
              <input id="fp-qual" className="input mono num" value={patrQualEq} onChange={(e) => setPatrQualEq(e.target.value)} />
            </div>
            <div className="field">
              <label htmlFor="fp-nonqual">Box 5 Nonqualified Equity ($)</label>
              <input id="fp-nonqual" className="input mono num" value={patrNonQualEq} onChange={(e) => setPatrNonQualEq(e.target.value)} />
            </div>
            <div className="field">
              <label htmlFor="fp-dpad">§199A(g) DPAD ($)</label>
              <input id="fp-dpad" className="input mono num" value={patrDpad} onChange={(e) => setPatrDpad(e.target.value)} />
            </div>
          </div>
          <div className="form-grid">
            <div className="field">
              <label htmlFor="fp-dep">Deposit Cash Into</label>
              <select id="fp-dep" className="select mono" value={patrDepositAcct} onChange={(e) => setPatrDepositAcct(e.target.value)}>
                <option value="1100">1100 — Operating Checking</option>
                <option value="1120">1120 — Undeposited Funds</option>
              </select>
            </div>
            <div className="field">
              <label htmlFor="fp-ent">Enterprise (Optional)</label>
              <input id="fp-ent" className="input" value={patrEnterprise} onChange={(e) => setPatrEnterprise(e.target.value)} />
            </div>
          </div>
        </form>
      </DrawerModal>

      {/* Modal 4b: Redeem Co-op Equity */}
      <DrawerModal
        open={redeemModalOpen}
        onClose={() => setRedeemModalOpen(false)}
        title="Redeem Retained Co-op Equity"
        subtitle="Qualified redemptions reduce Co-op Equity (1820, nontaxable return of basis); nonqualified redemptions recognize patronage income."
        width="md"
        testId="farm-redeem-modal"
        footer={
          <>
            <button type="button" className="btn" onClick={() => setRedeemModalOpen(false)}>Cancel</button>
            <button type="submit" form="farm-redeem-form" className="btn btn-primary" disabled={submitting}>
              {submitting ? "Posting…" : "Post Equity Redemption"}
            </button>
          </>
        }
      >
        <form id="farm-redeem-form" onSubmit={(e) => void handleRedeemEquity(e)} style={{ display: "flex", flexDirection: "column", gap: 10 }}>
          <div className="form-grid">
            <div className="field">
              <label htmlFor="fr-date">Date</label>
              <input id="fr-date" type="date" className="input mono" value={redDate} onChange={(e) => setRedDate(e.target.value)} required />
            </div>
            <div className="field">
              <label htmlFor="fr-coop">Cooperative Name</label>
              <input id="fr-coop" className="input" value={redCoop} onChange={(e) => setRedCoop(e.target.value)} required />
            </div>
            <div className="field">
              <label htmlFor="fr-dep">Deposit Account</label>
              <select id="fr-dep" className="select mono" value={redDepositAcct} onChange={(e) => setRedDepositAcct(e.target.value)}>
                <option value="1100">1100 — Operating Checking</option>
                <option value="1120">1120 — Undeposited Funds</option>
              </select>
            </div>
          </div>
          <div className="form-grid">
            <div className="field">
              <label htmlFor="fr-qual">Qualified Equity Redeemed ($)</label>
              <input id="fr-qual" className="input mono num" value={redQualAmt} onChange={(e) => setRedQualAmt(e.target.value)} />
            </div>
            <div className="field">
              <label htmlFor="fr-nonqual">Nonqualified Equity Redeemed ($)</label>
              <input id="fr-nonqual" className="input mono num" value={redNonQualAmt} onChange={(e) => setRedNonQualAmt(e.target.value)} />
            </div>
          </div>
          <div className="field">
            <label htmlFor="fr-notes">Notes</label>
            <input id="fr-notes" className="input" value={redNotes} onChange={(e) => setRedNotes(e.target.value)} />
          </div>
        </form>
      </DrawerModal>

      {/* Modal 5a: Record CCC Loan */}
      <DrawerModal
        open={cccModalOpen}
        onClose={() => setCccModalOpen(false)}
        title="Record USDA FSA / CCC Commodity Loan"
        width="md"
        testId="farm-ccc-modal"
        footer={
          <>
            <button type="button" className="btn" onClick={() => setCccModalOpen(false)}>Cancel</button>
            <button type="submit" form="farm-ccc-form" className="btn btn-primary" disabled={submitting}>
              {submitting ? "Posting…" : "Post CCC Loan"}
            </button>
          </>
        }
      >
        <form id="farm-ccc-form" onSubmit={(e) => void handleRecordCccLoan(e)} style={{ display: "flex", flexDirection: "column", gap: 10 }}>
          <div className="form-grid">
            <div className="field">
              <label htmlFor="fccc-id">CCC Loan #</label>
              <input id="fccc-id" className="input mono" value={cccId} onChange={(e) => setCccId(e.target.value)} required />
            </div>
            <div className="field">
              <label htmlFor="fccc-comm">Commodity</label>
              <select id="fccc-comm" className="select" value={cccCommodity} onChange={(e) => setCccCommodity(e.target.value)}>
                <option value="corn">No. 2 Yellow Corn</option>
                <option value="soybeans">Soybeans</option>
                <option value="wheat">Winter Wheat</option>
                <option value="sorghum">Grain Sorghum</option>
              </select>
            </div>
            <div className="field">
              <label htmlFor="fccc-date">Origination Date</label>
              <input
                id="fccc-date"
                type="date"
                className="input mono"
                value={cccDate}
                onChange={(e) => {
                  setCccDate(e.target.value);
                  setCccMatDate(addMonthsIso(e.target.value, 9));
                }}
              />
            </div>
            <div className="field">
              <label htmlFor="fccc-mat">Maturity Date</label>
              <input id="fccc-mat" type="date" className="input mono" value={cccMatDate} onChange={(e) => setCccMatDate(e.target.value)} required />
            </div>
          </div>
          <div className="form-grid">
            <div className="field">
              <label htmlFor="fccc-bu">Pledged Bushels</label>
              <input id="fccc-bu" className="input mono num" value={cccBushels} onChange={(e) => setCccBushels(e.target.value)} required />
            </div>
            <div className="field">
              <label htmlFor="fccc-rate">County Loan Rate ($/bu)</label>
              <input id="fccc-rate" className="input mono num" value={cccRate} onChange={(e) => setCccRate(e.target.value)} required />
            </div>
            <div className="field">
              <label htmlFor="fccc-apr">APR (%)</label>
              <input id="fccc-apr" className="input mono num" value={cccApr} onChange={(e) => setCccApr(e.target.value)} />
            </div>
            <div className="field">
              <label htmlFor="fccc-elec">Tax Election</label>
              <select id="fccc-elec" className="select" value={cccElection} onChange={(e) => setCccElection(e.target.value as AgCccLoanTaxElection)}>
                <option value="loan_liability">Balance Sheet Loan (2500)</option>
                <option value="section77_income">IRC §77 Income Election (4150)</option>
              </select>
            </div>
          </div>
          <div className="form-grid">
            <div className="field">
              <label htmlFor="fccc-cyr">Crop Year</label>
              <input id="fccc-cyr" type="number" className="input mono" value={cccCropYear} onChange={(e) => setCccCropYear(e.target.value)} />
            </div>
            <div className="field">
              <label htmlFor="fccc-ent">Enterprise</label>
              <input id="fccc-ent" className="input" value={cccEnterprise} onChange={(e) => setCccEnterprise(e.target.value)} />
            </div>
          </div>
        </form>
      </DrawerModal>

      {/* Modal 5b: Settle CCC Loan */}
      <DrawerModal
        open={Boolean(settleLoanTarget)}
        onClose={() => setSettleLoanTarget(null)}
        title={settleLoanTarget ? `Settle CCC Loan ${settleLoanTarget.loan_id}` : "Settle CCC Loan"}
        subtitle="Record cash repayment (with Marketing Loan Gain if paid below principal), LDP payment, or commodity forfeiture."
        width="md"
        testId="farm-ccc-settle-modal"
        footer={
          <>
            <button type="button" className="btn" onClick={() => setSettleLoanTarget(null)}>Cancel</button>
            <button type="submit" form="farm-ccc-settle-form" className="btn btn-primary" disabled={submitting}>
              {submitting ? "Settling…" : "Post CCC Settlement"}
            </button>
          </>
        }
      >
        <form id="farm-ccc-settle-form" onSubmit={(e) => void handleSettleCccLoan(e)} style={{ display: "flex", flexDirection: "column", gap: 10 }}>
          <div className="form-grid">
            <div className="field">
              <label htmlFor="fcs-date">Date</label>
              <input id="fcs-date" type="date" className="input mono" value={settleDate} onChange={(e) => setSettleDate(e.target.value)} required />
            </div>
            <div className="field">
              <label htmlFor="fcs-kind">Settlement Kind</label>
              <select id="fcs-kind" className="select" value={settleKind} onChange={(e) => setSettleKind(e.target.value as AgCccSettlementKind)}>
                <option value="cash_repayment">Cash Repayment / Marketing Loan Gain</option>
                <option value="ldp_payment">Loan Deficiency Payment (LDP)</option>
                <option value="commodity_forfeiture">Commodity Forfeiture</option>
              </select>
            </div>
            <div className="field">
              <label htmlFor="fcs-bank">Bank Account</label>
              <select id="fcs-bank" className="select mono" value={settleBank} onChange={(e) => setSettleBank(e.target.value)}>
                <option value="1100">1100 — Operating Checking</option>
                <option value="1110">1110 — Reserve / Savings</option>
              </select>
            </div>
          </div>
          <div className="form-grid">
            <div className="field">
              <label htmlFor="fcs-prin">Principal Retired ($)</label>
              <input id="fcs-prin" className="input mono num" value={settlePrincipal} onChange={(e) => setSettlePrincipal(e.target.value)} />
            </div>
            <div className="field">
              <label htmlFor="fcs-cash">Cash Paid / Received ($)</label>
              <input id="fcs-cash" className="input mono num" value={settleCash} onChange={(e) => setSettleCash(e.target.value)} />
            </div>
            <div className="field">
              <label htmlFor="fcs-int">Interest Paid ($)</label>
              <input id="fcs-int" className="input mono num" value={settleInterest} onChange={(e) => setSettleInterest(e.target.value)} />
            </div>
          </div>
          <div className="field">
            <label htmlFor="fcs-notes">Notes</label>
            <input id="fcs-notes" className="input" value={settleNotes} onChange={(e) => setSettleNotes(e.target.value)} />
          </div>
        </form>
      </DrawerModal>

      {/* Modal 6a: Add Crop-Share Lease */}
      <DrawerModal
        open={leaseModalOpen}
        onClose={() => setLeaseModalOpen(false)}
        title="Add Crop-Share Lease (IRS Form 4835)"
        subtitle="Crop-share leases are exempt from Form 1099-MISC; Bomcad generates the annual Form 4835 landlord statement automatically."
        width="md"
        testId="farm-lease-modal"
        footer={
          <>
            <button type="button" className="btn" onClick={() => setLeaseModalOpen(false)}>Cancel</button>
            <button type="submit" form="farm-lease-form" className="btn btn-primary" disabled={submitting}>
              {submitting ? "Saving…" : "Save Crop-Share Lease"}
            </button>
          </>
        }
      >
        <form id="farm-lease-form" onSubmit={(e) => void handleUpsertLease(e)} style={{ display: "flex", flexDirection: "column", gap: 10 }}>
          <div className="form-grid">
            <div className="field">
              <label htmlFor="fl-llname">Landlord Name</label>
              <input id="fl-llname" className="input" placeholder="e.g. Margaret Olson Estate" value={leaseLandlordName} onChange={(e) => setLeaseLandlordName(e.target.value)} required />
            </div>
            <div className="field">
              <label htmlFor="fl-tract">Field / Tract</label>
              <input id="fl-tract" className="input" value={leaseTract} onChange={(e) => setLeaseTract(e.target.value)} required />
            </div>
          </div>
          <div className="form-grid">
            <div className="field">
              <label htmlFor="fl-ac">Acres</label>
              <input id="fl-ac" className="input mono num" value={leaseAcres} onChange={(e) => setLeaseAcres(e.target.value)} />
            </div>
            <div className="field">
              <label htmlFor="fl-op">Operator Share (%)</label>
              <input
                id="fl-op"
                className="input mono num"
                value={leaseOpShare}
                onChange={(e) => {
                  setLeaseOpShare(e.target.value);
                  const num = parseDecimal(e.target.value);
                  if (num >= 0 && num <= 100) setLeaseLlShare((100 - num).toString());
                }}
              />
            </div>
            <div className="field">
              <label htmlFor="fl-ll">Landlord Share (%)</label>
              <input id="fl-ll" className="input mono num" value={leaseLlShare} onChange={(e) => setLeaseLlShare(e.target.value)} />
            </div>
          </div>
          <div className="form-grid">
            <div className="field">
              <label htmlFor="fl-start">Lease Start</label>
              <input id="fl-start" type="date" className="input mono" value={leaseStart} onChange={(e) => setLeaseStart(e.target.value)} required />
            </div>
            <div className="field">
              <label htmlFor="fl-end">Lease End (Optional)</label>
              <input id="fl-end" type="date" className="input mono" value={leaseEnd} onChange={(e) => setLeaseEnd(e.target.value)} />
            </div>
          </div>
          <label style={{ display: "inline-flex", alignItems: "center", gap: 6, fontSize: "var(--text-sm)" }}>
            <input type="checkbox" checked={leaseShareInputs} onChange={(e) => setLeaseShareInputs(e.target.checked)} />
            <span>Share input expenses (seed, fertilizer, chemicals) in the same split</span>
          </label>
          <div className="field">
            <label htmlFor="fl-notes">Notes</label>
            <input id="fl-notes" className="input" value={leaseNotes} onChange={(e) => setLeaseNotes(e.target.value)} />
          </div>
        </form>
      </DrawerModal>

      {/* Modal 6b: Record Crop-Share Split */}
      <DrawerModal
        open={Boolean(splitModalLease)}
        onClose={() => setSplitModalLease(null)}
        title={splitModalLease ? `Record Crop-Share Split — ${splitModalLease.field_tract}` : "Record Crop-Share Split"}
        subtitle={
          splitModalLease
            ? `${splitModalLease.operator_share_pct}% Operator / ${splitModalLease.landlord_share_pct}% ${splitModalLease.landlord_name} (Form 4835)`
            : undefined
        }
        width="md"
        testId="farm-crop-split-modal"
        footer={
          <>
            <button type="button" className="btn" onClick={() => setSplitModalLease(null)}>Cancel</button>
            <button type="submit" form="farm-split-form" className="btn btn-primary" disabled={submitting}>
              {submitting ? "Posting…" : "Post Split"}
            </button>
          </>
        }
      >
        <form id="farm-split-form" onSubmit={(e) => void handleRecordCropShareSplit(e)} style={{ display: "flex", flexDirection: "column", gap: 10 }}>
          <div className="form-grid">
            <div className="field">
              <label htmlFor="fsp-date">Date</label>
              <input id="fsp-date" type="date" className="input mono" value={splitDate} onChange={(e) => setSplitDate(e.target.value)} required />
            </div>
            <div className="field">
              <label htmlFor="fsp-kind">Transaction Kind</label>
              <select
                id="fsp-kind"
                className="select"
                value={splitKind}
                onChange={(e) => {
                  const k = e.target.value as AgCropShareEntryKind;
                  setSplitKind(k);
                  setSplitOpAcct(
                    k === "grain_sale" ? defaultCropRevenueAcct : defaultSharedInputAcct,
                  );
                }}
              >
                <option value="grain_sale">Grain Sale Proceeds</option>
                <option value="shared_input_expense">Shared Input Expense (Seed/Fert/Chem)</option>
              </select>
            </div>
            <div className="field">
              <label htmlFor="fsp-total">100% Total Amount ($)</label>
              <input id="fsp-total" className="input mono num" value={splitTotal} onChange={(e) => setSplitTotal(e.target.value)} required />
            </div>
          </div>
          <div className="form-grid">
            <div className="field">
              <label htmlFor="fsp-acct">Operator Account</label>
              <input
                id="fsp-acct"
                list="farm-crop-share-coa-options"
                className="input mono"
                value={splitOpAcct}
                onChange={(e) => setSplitOpAcct(e.target.value)}
                required
                data-testid="crop-share-operator-account"
              />
              <datalist id="farm-crop-share-coa-options">
                {liveCoaAccounts.map((a) => (
                  <option key={a.code} value={a.code}>
                    {a.code} — {a.name}
                  </option>
                ))}
              </datalist>
            </div>
            <div className="field">
              <label htmlFor="fsp-bank">Bank / Settlement Account</label>
              <select id="fsp-bank" className="select mono" value={splitSettleAcct} onChange={(e) => setSplitSettleAcct(e.target.value)}>
                <option value="1100">1100 — Operating Checking</option>
                <option value="2100">2100 — Accounts Payable</option>
              </select>
            </div>
            <div className="field">
              <label htmlFor="fsp-ent">Enterprise</label>
              <input id="fsp-ent" className="input" value={splitEnterprise} onChange={(e) => setSplitEnterprise(e.target.value)} />
            </div>
          </div>
          <div className="field">
            <label htmlFor="fsp-desc">Description</label>
            <input id="fsp-desc" className="input" placeholder="e.g. Cargill Corn Delivery or Anhydrous Fertilizer" value={splitDesc} onChange={(e) => setSplitDesc(e.target.value)} required />
          </div>
          <label style={{ display: "inline-flex", alignItems: "center", gap: 6, fontSize: "var(--text-sm)" }}>
            <input type="checkbox" checked={splitPostGl} onChange={(e) => setSplitPostGl(e.target.checked)} />
            <span>Post operator share directly to books ledger</span>
          </label>
        </form>
      </DrawerModal>

      {/* Record Deferred Payment Modal (IRC § 453) */}
      <DrawerModal
        open={Boolean(deferredPayContract)}
        onClose={() => setDeferredPayContract(null)}
        title={`Record Deferred Payment — ${deferredPayContract?.contract_id ?? ""}`}
        subtitle="Posts cash receipt into the chosen bank account for an IRC § 453 deferred grain contract."
        width="md"
        testId="farm-deferred-payment-modal"
        footer={
          <>
            <button type="button" className="btn" onClick={() => setDeferredPayContract(null)}>
              Cancel
            </button>
            <button
              type="submit"
              form="farm-deferred-pay-form"
              className="btn btn-primary"
              disabled={
                submitting ||
                (deferredLookupLoading && !deferredPayInvoiceId.trim()) ||
                (deferredManualFallbackBlocked && !deferredPayAllowManual)
              }
              data-testid="farm-deferred-pay-submit"
            >
              {submitting ? "Posting…" : "Record Payment Receipt"}
            </button>
          </>
        }
      >
        <form
          id="farm-deferred-pay-form"
          onSubmit={(e) => void handleRecordDeferredPayment(e)}
          style={{ display: "flex", flexDirection: "column", gap: 10 }}
        >
          <div className="form-grid">
            <div className="field">
              <label htmlFor="fdp-date">Payment Receipt Date</label>
              <input
                id="fdp-date"
                type="date"
                className="input mono"
                value={deferredPayDate}
                onChange={(e) => setDeferredPayDate(e.target.value)}
                required
              />
            </div>
            <div className="field">
              <label htmlFor="fdp-amount">Payment Received ($)</label>
              <input
                id="fdp-amount"
                className="input mono num"
                value={deferredPayAmount}
                onChange={(e) => setDeferredPayAmount(e.target.value)}
                required
              />
            </div>
            <div className="field">
              <label htmlFor="fdp-bank">Deposit Account</label>
              <select
                id="fdp-bank"
                className="select mono"
                value={deferredPayBank}
                onChange={(e) => setDeferredPayBank(e.target.value)}
              >
                <option value="1100">1100 — Operating Checking</option>
                <option value="1110">1110 — Reserve / Savings</option>
                <option value="1120">1120 — Undeposited Funds</option>
              </select>
            </div>
            <div className="field">
              <label htmlFor="fdp-inv">Deferred delivery this pays</label>
              {activeDeferredCandidates.length > 0 ? (
                <select
                  id="fdp-inv"
                  className="select"
                  data-testid="farm-deferred-invoice-select"
                  value={
                    activeDeferredCandidates.some((c) => c.invoiceId === deferredPayInvoiceId)
                      ? deferredPayInvoiceId
                      : ""
                  }
                  onChange={(e) => {
                    const nextId = e.target.value;
                    setDeferredPayInvoiceTouched(true);
                    setDeferredPayInvoiceId(nextId);
                    setDeferredPayAllowManual(false);
                    const picked = activeDeferredCandidates.find((c) => c.invoiceId === nextId);
                    if (picked && picked.openAmount > 0) {
                      setDeferredPayAmount(picked.openAmount.toFixed(2));
                    }
                  }}
                >
                  {activeDeferredCandidates.map((c) => (
                    <option key={c.invoiceId} value={c.invoiceId} disabled={c.isSettled}>
                      {c.customerName}
                      {c.ticketId ? ` · ticket ${c.ticketId}` : ""} · delivered{" "}
                      {c.deliveryDate ? formatShortDate(c.deliveryDate, true) : "earlier"} ·{" "}
                      {c.isSettled ? "Paid" : `${formatMoney(c.openAmount)} open`}
                    </option>
                  ))}
                  <option value="">Not tied to a delivery (manual journal entry)</option>
                </select>
              ) : (
                !deferredLookupLoading && (
                  <div id="fdp-inv" style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                    No deliveries on this contract are waiting for payment.
                  </div>
                )
              )}
            </div>
          </div>
          {deferredLookupLoading && !deferredPayInvoiceId.trim() && (
            <div className="banner banner-info">
              <span>Checking all-year deferred grain deliveries and open AR invoices…</span>
            </div>
          )}
          {deferredPayInvoiceId.trim().length > 0 && (
            <div className="banner banner-info" data-testid="farm-deferred-invoice-banner">
              <span>
                Settles the deferred{" "}
                <strong>
                  {activeDeferredCandidates.find((c) => c.invoiceId === deferredPayInvoiceId.trim())
                    ?.customerName ?? deferredPayContract?.buyer_name}
                </strong>{" "}
                delivery via AR payment receipt (clears GL 1200 AR and preserves Cash-Basis gross-up and IRC § 77
                basis relief).
              </span>
            </div>
          )}
          {deferredManualFallbackBlocked && (
            <div
              className="banner banner-warn"
              data-testid="farm-deferred-manual-warning"
              style={{ flexDirection: "column", alignItems: "flex-start", gap: 8 }}
            >
              <div>
                <strong>Deferred AR invoice settlement bypassed:</strong>{" "}
                {openDeferredCandidates.length > 0 ? (
                  <>
                    An open deferred delivery to {openDeferredCandidates[0].customerName} is waiting on this
                    contract. Posting a raw manual{" "}
                    <span className="mono">
                      Dr {deferredPayBank} / Cr {defaultCropRevenueAcct}
                    </span>{" "}
                    journal entry will double-count accrual revenue, leave Accounts Receivable overstated, and
                    omit Cash-Basis settlement gross-up and IRC § 77 basis relief. Select the deferred invoice
                    above to settle it cleanly.
                  </>
                ) : (
                  <>
                    This contract already has{" "}
                    <span className="mono">{deferredPayContract?.delivered_bushels} bu</span> delivered.
                    Posting a raw manual{" "}
                    <span className="mono">
                      Dr {deferredPayBank} / Cr {defaultCropRevenueAcct}
                    </span>{" "}
                    entry without a linked <span className="mono">GRAIN-DEF-*</span> invoice can double-count
                    accrual revenue, leave AR overstated, and omit Cash-Basis gross-up and IRC § 77 basis
                    relief.
                  </>
                )}
              </div>
              <label style={{ display: "inline-flex", alignItems: "center", gap: 6, cursor: "pointer" }}>
                <input
                  type="checkbox"
                  checked={deferredPayAllowManual}
                  onChange={(e) => setDeferredPayAllowManual(e.target.checked)}
                  data-testid="farm-deferred-manual-override-checkbox"
                />
                <span>
                  I understand this skips deferred AR invoice settlement and may double-count accrual revenue —
                  post manual Dr {deferredPayBank} / Cr {defaultCropRevenueAcct} entry anyway
                </span>
              </label>
            </div>
          )}
          <div className="field">
            <label htmlFor="fdp-memo">Memo</label>
            <input
              id="fdp-memo"
              className="input"
              value={deferredPayMemo}
              onChange={(e) => setDeferredPayMemo(e.target.value)}
            />
          </div>
        </form>
      </DrawerModal>
    </div>
  );
}
