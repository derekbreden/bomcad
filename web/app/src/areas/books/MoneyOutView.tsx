import React, { useEffect, useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import type { ColumnDef } from "@tanstack/react-table";
import {
  AlertTriangle,
  Building2,
  Download,
  Landmark,
  Plus,
  Printer,
  Receipt,
  Truck,
  UserCheck,
  Users,
} from "lucide-react";
import { DataTable } from "../../components/DataTable";
import { RowActionMenu } from "../../components/RowActionMenu";
import { bomcadApi } from "../../api/client";
import { DEMO_BILLS, type DemoVendorBill } from "../../data/demoWorkspace";
import { formatStatusLabel } from "../../lib/enumLabels";
import {
  countOf,
  formatMoney,
  formatShortDate,
  parseDecimal,
  todayIsoDate,
  triggerBlobDownload,
} from "../../lib/format";
import { consumeNavHint, useNavHintListener } from "../../lib/navHints";
import { getProfileConfig } from "../../lib/profiles";
import { useAppState, useCapabilities } from "../../state/AppStateContext";
import type {
  AllocationBasis,
  LandedCostCharge,
  LandedCostRequest,
  WriteCheckV2Request,
} from "../../types/domain";
import {
  VoidCheckConfirmModal,
  type CheckbookAccountOption,
  type VoidConfirmTarget,
} from "./components/CheckbookActionModals";
import {
  CompanyTaxInfoModal,
  defaultTaxYear,
  TaxYearSelect,
} from "./components/CompanyTaxInfoModal";
import {
  ContactPickerField,
  ContactsBookPanel,
  extractMasterContacts,
} from "./components/ContactsBookPanel";
import { ReceiptInboxPanel } from "./components/ReceiptInboxPanel";
import { AccountSearchSelect, SearchSelect } from "./components/SearchSelect";
import {
  NachaAchModal,
  NewVendorBillModal,
  PayBillModal,
  PurchaseOrderModal,
  VendorTaxProfileModal,
} from "./components/VendorBillCheckModals";

interface RichBillRow extends DemoVendorBill {
  vendorId?: string;
  openAmount: string;
  form1099Type?: string;
  lineAccounts?: string[];
}

interface Vendor1099Row {
  id: string;
  vendor: string;
  tin?: string;
  category: string;
  amount: string;
  boxLabel: string;
  w9OnFile: boolean;
  unprofiled?: boolean;
  entityType?: string;
  excludedCardAmount?: string;
  exclusionReason?: string;
}

interface LiveCheckRow {
  check_id: string;
  check_number: string;
  bank_account_code: string;
  date: string;
  payee_name: string;
  memo: string;
  total_amount: string;
  status: string;
}

interface LivePoRow {
  po_id: string;
  date: string;
  vendor_name: string;
  part_id: string;
  total_amount: string;
  status: string;
}

interface ProcurementReceipt {
  gr_id: string;
  po_id: string;
  receipt_date: string;
  plant: string;
  lines: {
    part_id: string;
    quantity_received: string;
    unit: string;
    storage_location?: string;
    extended_value: { amount: string; currency: string };
  }[];
}

function receiptLabels(receipt: ProcurementReceipt) {
  const parts = receipt.lines.map(line => line.part_id);
  const quantities = receipt.lines.map(line => `${line.quantity_received} ${line.unit}`);
  const total = receipt.lines.reduce((sum, line) => sum + parseDecimal(line.extended_value.amount), 0);
  return {
    parts: parts.join(", "),
    quantities: quantities.join(", "),
    label: receipt.lines.map((line, i) => [line.part_id + " × " + quantities[i], line.storage_location].filter(Boolean).join(" · ")).join(", "),
    detail: [receipt.gr_id, receipt.plant, formatShortDate(receipt.receipt_date, true)].join(" · "),
    amount: formatMoney(total, receipt.lines[0].extended_value.currency),
  };
}

function extractArrayField(raw: unknown, key: string): Array<Record<string, unknown>> | null {
  if (Array.isArray(raw)) return raw as Array<Record<string, unknown>>;
  if (raw && typeof raw === "object" && Array.isArray((raw as Record<string, unknown>)[key])) {
    return (raw as Record<string, unknown>)[key] as Array<Record<string, unknown>>;
  }
  return null;
}

function extractLiveBills(raw: unknown): RichBillRow[] | null {
  const list = extractArrayField(raw, "bills");
  if (!list) return null;
  return list.map((b, idx) => {
    const st = String(b.status ?? "open").toLowerCase();
    const amount = String(b.amount ?? "0.00");
    const lineAccounts = Array.isArray(b.lines)
      ? (b.lines as Array<Record<string, unknown>>).map((l) => String(l.account_code ?? l.account ?? "").trim()).filter(Boolean)
      : undefined;
    return {
      id: String(b.bill_id ?? b.internal_bill_id ?? `BILL-${idx + 1}`),
      vendorId: typeof b.vendor_id === "string" ? b.vendor_id : undefined,
      vendor: String(b.vendor_name ?? b.vendor_id ?? "Vendor"),
      billDate: String(b.date ?? ""),
      dueDate: String(b.due_date ?? ""),
      amount,
      openAmount: String(b.open_amount ?? (st.includes("paid") ? "0.00" : amount)),
      status: st.includes("paid") ? "Paid" : "Open",
      poRef: String(b.printed_reference || b.po_id || "—"),
      category: String(b.offset_account ?? "5000"),
      is1099: Boolean(b.is_1099 ?? false),
      form1099Type: typeof b.form_1099_type === "string" ? b.form_1099_type : undefined,
      lineAccounts,
    };
  });
}

function mapVendor1099List(
  rawList: unknown,
  defaultBoxLabel: string,
  missingW9Ids?: Set<string>,
  forceUnprofiled = false,
): Vendor1099Row[] {
  if (!Array.isArray(rawList)) return [];
  return (rawList as Array<Record<string, unknown>>).map((v, idx) => {
    const id = String(v.vendor_id ?? v.payee_id ?? `V1099-${idx + 1}`);
    const tin = typeof v.tin_or_ein === "string" && v.tin_or_ein.trim() ? v.tin_or_ein.trim() : undefined;
    const unprofiled = forceUnprofiled || v.unprofiled === true || v.profile_missing === true || /^(?:UNPROFILED|DIRECT)-/i.test(id);
    const missingW9 = v.missing_w9 === true || Boolean(missingW9Ids?.has(id)) || (unprofiled && !tin) || (!Boolean(v.w9_on_file) && !tin);
    return {
      id,
      vendor: String(v.legal_name ?? v.payee_name ?? v.vendor_name ?? v.name ?? id),
      tin,
      category: String(v.box_label ?? v.form_1099_type ?? defaultBoxLabel),
      amount: String(v.reportable_amount ?? v.total_amount ?? v.amount ?? "0.00"),
      boxLabel: String(v.box_label ?? defaultBoxLabel),
      w9OnFile: !missingW9,
      unprofiled,
      entityType: typeof v.entity_type === "string" ? v.entity_type : undefined,
      excludedCardAmount: v.excluded_card_or_pse_amount !== undefined ? String(v.excluded_card_or_pse_amount) : undefined,
      exclusionReason: typeof v.exclusion_reason === "string" ? v.exclusion_reason : undefined,
    };
  });
}

function extractLive1099Summary(
  raw: unknown,
  thresholdLabel = "$600",
  extraMissingW9Ids: string[] = [],
): { reportable: Vendor1099Row[]; belowThreshold: Vendor1099Row[]; excludedCorporate: Vendor1099Row[] } | null {
  if (!raw || typeof raw !== "object") return null;
  const rec = raw as Record<string, unknown>;
  const missingIds = new Set<string>(extraMissingW9Ids);
  if (Array.isArray(rec.missing_w9_vendor_ids)) {
    for (const id of rec.missing_w9_vendor_ids) {
      if (id != null && String(id).trim()) missingIds.add(String(id).trim());
    }
  }
  const seen = new Set<string>();
  const reportable = [
    ...mapVendor1099List(rec.nec_vendors, "1099-NEC Box 1", missingIds),
    ...mapVendor1099List(rec.misc_rent_vendors, "1099-MISC Box 1", missingIds),
    ...mapVendor1099List(rec.misc_medical_vendors, "1099-MISC Box 6", missingIds),
    ...mapVendor1099List(rec.misc_vendors, "1099-MISC", missingIds),
    ...mapVendor1099List(rec.unprofiled_vendors ?? rec.unprofiled_payees ?? rec.missing_w9_vendors, "Needs W-9 Profile", missingIds, true),
  ].filter((row) => {
    const key = row.id.toLowerCase();
    if (seen.has(key)) return false;
    seen.add(key);
    return true;
  });
  return {
    reportable,
    belowThreshold: mapVendor1099List(rec.below_threshold_vendors, `Below ${thresholdLabel} Threshold`, missingIds),
    excludedCorporate: mapVendor1099List(rec.excluded_corporate_vendors, "Corporate Exempt", missingIds),
  };
}

function extractLiveChecks(raw: unknown): LiveCheckRow[] {
  return (extractArrayField(raw, "checks") ?? []).map((c, idx) => ({
    check_id: String(c.check_id ?? `CHK-${idx + 1}`),
    check_number: String(c.check_number ?? ""),
    bank_account_code: String(c.bank_account_code ?? "1100"),
    date: String(c.date ?? ""),
    payee_name: String(c.payee_name ?? ""),
    memo: String(c.memo ?? ""),
    total_amount: String(c.total_amount ?? "0.00"),
    status: String(c.status ?? "issued"),
  }));
}

function extractLivePos(raw: unknown): LivePoRow[] {
  return (extractArrayField(raw, "purchase_orders") ?? []).map((p, idx) => ({
    po_id: String(p.po_id ?? p.id ?? `PO-${idx + 1}`),
    date: String(p.date ?? p.order_date ?? ""),
    vendor_name: String(p.vendor_name ?? p.vendor_id ?? "Supplier"),
    part_id: String(p.part_id ?? ""),
    total_amount: String(p.total_amount ?? "0.00"),
    status: String(p.status ?? "open"),
  }));
}

type CoaOptionWithMeta = CheckbookAccountOption & { taxLineHint?: string };

function extractCoaOptions(raw: unknown): CoaOptionWithMeta[] {
  return (extractArrayField(raw, "accounts") ?? [])
    .filter((a) => typeof a?.code === "string")
    .map((a) => ({
      code: String(a.code),
      name: String(a.name ?? a.code),
      role: String(a.role ?? "other").toLowerCase(),
      accountType: String(a.account_type ?? ""),
      balance: String(a.balance ?? "0.00"),
      active: a.active !== false,
      taxLineHint: typeof a.tax_line_hint === "string" ? a.tax_line_hint : undefined,
    }));
}

function formatBill1099Label(raw?: string): string | null {
  if (!raw) return null;
  const k = raw.trim().toLowerCase();
  if (!k || k === "none") return null;
  if (k === "misc_medical" || k.includes("box 6") || k.includes("medical")) return "1099-MISC Box 6";
  if (k === "misc_rent" || k.includes("misc box 1") || k.includes("rent")) return "1099-MISC Box 1";
  if (k === "nec" || k.includes("1099-nec")) return "1099-NEC";
  return null;
}

function billVendorKey(b: RichBillRow): string {
  return (b.vendorId?.trim() || b.vendor.trim()).toLowerCase();
}

function billSelectionKey(b: RichBillRow): string {
  return JSON.stringify([billVendorKey(b), b.id, b.openAmount]);
}

function billReference(b: RichBillRow): string {
  return b.poRef && b.poRef !== "—" ? b.poRef : b.id;
}

function formatEntityTypeLabel(raw: string | undefined): string {
  if (!raw) return "Corporation";
  const key = raw.trim().toLowerCase();
  if (key === "c_corp" || key === "ccorp") return "C-Corp";
  if (key === "s_corp" || key === "scorp") return "S-Corp";
  if (key === "llc_corp" || key === "llc_c_corp" || key === "llc_s_corp") return "LLC (Taxed as Corp)";
  if (key === "sole_prop" || key === "sole_proprietor") return "Sole Proprietor";
  if (key === "partnership") return "Partnership";
  if (key === "llc") return "LLC";
  return formatStatusLabel(raw);
}

export function MoneyOutView() {
  const {
    activeTenant,
    activeTenantObj,
    activeTenantProfile,
    hanaMeta,
    showAllWorkspaces,
    isLiveServerConnected,
    liveAuthenticated,
    inspect,
    pushToast,
    reportApiError,
  } = useAppState();
  const caps = useCapabilities();
  const queryClient = useQueryClient();

  const profileCfg = useMemo(
    () =>
      getProfileConfig(activeTenantProfile, {
        isLive: isLiveServerConnected,
        hasHanaSandbox: hanaMeta.active,
      }),
    [activeTenantProfile, isLiveServerConnected, hanaMeta.active],
  );
  const booksDefaults = profileCfg.books;
  const isAgFarm = booksDefaults.scheduleF;
  const showLandedCostTab = booksDefaults.landedCost || showAllWorkspaces;

  const [subtab, setSubtab] = useState<"bills" | "checks" | "vendors" | "landed" | "1099">("bills");
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [taxYear1099, setTaxYear1099] = useState<number>(() => defaultTaxYear());
  const [companyTaxModalOpen, setCompanyTaxModalOpen] = useState(false);

  useEffect(() => {
    if (!showLandedCostTab && subtab === "landed") {
      setSubtab("bills");
    }
  }, [showLandedCostTab, subtab]);

  useNavHintListener(() => {
    const requested = consumeNavHint("bomcad.books.moneyOutTab");
    if (requested === "bills" || requested === "checks" || requested === "vendors" || requested === "1099") {
      setSubtab(requested);
    }
  });

  // Transactional drawers
  const [newBillOpen, setNewBillOpen] = useState(false);
  const [payBillTarget, setPayBillTarget] = useState<{
    id: string;
    vendor: string;
    vendorId?: string;
    amount: string;
  } | null>(null);
  const [poModalMode, setPoModalMode] = useState<null | "create" | "receive">(null);
  const [w9ModalOpen, setW9ModalOpen] = useState(false);
  const [nachaModalOpen, setNachaModalOpen] = useState(false);
  const [voidCheckTarget, setVoidCheckTarget] = useState<VoidConfirmTarget | null>(null);

  const [checkBankAccount, setCheckBankAccount] = useState("1100");
  const [checkStock, setCheckStock] = useState<"preprinted" | "blank">("preprinted");
  const [checkOffsetX, setCheckOffsetX] = useState<string>(() => {
    try { return localStorage.getItem("bomcad.checkOffsetX") || "0"; } catch { return "0"; }
  });
  const [checkOffsetY, setCheckOffsetY] = useState<string>(() => {
    try { return localStorage.getItem("bomcad.checkOffsetY") || "0"; } catch { return "0"; }
  });
  const [printingAlignmentTest, setPrintingAlignmentTest] = useState(false);
  const [batchPrintingChecks, setBatchPrintingChecks] = useState(false);
  const parsedOffsetX = Number.isFinite(Number(checkOffsetX)) ? Number(checkOffsetX) : 0;
  const parsedOffsetY = Number.isFinite(Number(checkOffsetY)) ? Number(checkOffsetY) : 0;
  const [checkPayee, setCheckPayee] = useState("");
  const [checkNumber, setCheckNumber] = useState("1048");
  const [checkDate, setCheckDate] = useState(todayIsoDate);
  const [checkExpenseAccount, setCheckExpenseAccount] = useState("");
  const [checkAmount, setCheckAmount] = useState("");
  const [checkMemo, setCheckMemo] = useState("");
  const [payingBills, setPayingBills] = useState(false);
  const [billsToPay, setBillsToPay] = useState<string[]>([]);
  const [billMemo, setBillMemo] = useState<string | null>(null);
  const [writingCheck, setWritingCheck] = useState(false);

  const [chosenPo, setChosenPo] = useState<string>();
  const [chosenReceipt, setChosenReceipt] = useState<string>();
  const [freightAmt, setFreightAmt] = useState("");
  const [tariffAmt, setTariffAmt] = useState("");
  const [dutyCostType, setDutyCostType] = useState<"tariff" | "customs_duty">("tariff");
  const [allocationBasis, setAllocationBasis] = useState<AllocationBasis>("by_value");
  const [freightVendorId, setFreightVendorId] = useState("");
  const [postingLanded, setPostingLanded] = useState(false);
  const [exportingIris, setExportingIris] = useState(false);

  const billsQuery = useQuery({
    queryKey: ["books-bills", activeTenant],
    queryFn: () => bomcadApi.booksOp<unknown>(activeTenant, "books.bills.list", { as_of: todayIsoDate() }),
    enabled: liveAuthenticated,
    retry: false,
  });
  const summary1099Query = useQuery({
    queryKey: ["books-1099", activeTenant, taxYear1099],
    queryFn: () => bomcadApi.booksOp<unknown>(activeTenant, "books.1099.summary", { year: taxYear1099 }),
    enabled: liveAuthenticated,
    retry: false,
  });
  const brandingQuery = useQuery({
    queryKey: ["company-branding", activeTenant, activeTenantObj?.companies?.[0]],
    queryFn: () => bomcadApi.getCompanyBranding(activeTenant, activeTenantObj?.companies?.[0]),
    enabled: liveAuthenticated,
    retry: false,
  });
  const irisPreviewQuery = useQuery({
    queryKey: ["finance-1099-iris-preview", activeTenant, taxYear1099],
    queryFn: () =>
      bomcadApi.export1099IrisFinance(activeTenant, {
        company: activeTenantObj?.companies?.[0],
        tax_year: taxYear1099,
        format: "csv",
        preview: true,
      }),
    enabled: liveAuthenticated && subtab === "1099",
    retry: false,
  });

  const resolvedPayerTin = (brandingQuery.data?.tax_id || irisPreviewQuery.data?.payer_tin || "").trim();
  const payerEinMissing = liveAuthenticated && !brandingQuery.isLoading && resolvedPayerTin.length === 0;

  const checksQuery = useQuery({
    queryKey: ["books-checks", activeTenant],
    queryFn: () => bomcadApi.booksOp<unknown>(activeTenant, "books.checks.list", {}),
    enabled: liveAuthenticated,
    retry: false,
  });
  const nextCheckNumQuery = useQuery({
    queryKey: ["books-checks-next-number", activeTenant, checkBankAccount],
    queryFn: () =>
      bomcadApi.booksOp<Record<string, unknown>>(activeTenant, "books.checks.next_number", {
        bank_account_code: checkBankAccount,
      }),
    enabled: liveAuthenticated,
    retry: false,
  });
  const accountsQuery = useQuery({
    queryKey: ["books-accounts", activeTenant],
    queryFn: () => bomcadApi.booksOp<unknown>(activeTenant, "books.accounts.list", {}),
    enabled: liveAuthenticated,
    retry: false,
  });
  const vendorsQuery = useQuery({
    queryKey: ["master-contacts", activeTenant, "vendors"],
    queryFn: () => bomcadApi.listMaster(activeTenant, "vendors", { company: activeTenantObj?.companies?.[0] ?? "US01", limit: 500 }),
    enabled: liveAuthenticated,
    retry: false,
  });
  const posQuery = useQuery({
    queryKey: ["books-pos", activeTenant],
    queryFn: () => bomcadApi.booksOp<unknown>(activeTenant, "books.po.list", {}),
    enabled: liveAuthenticated,
    retry: false,
  });
  const grsQuery = useQuery({
    queryKey: ["books-po-receipts", activeTenant, "landed"],
    queryFn: () => bomcadApi.booksOp<ProcurementReceipt[]>(activeTenant, "books.receipts_po.list", {
      for_landed_cost: true,
    }),
    enabled: liveAuthenticated && subtab === "landed",
    retry: false,
  });

  useEffect(() => {
    const nextNum = nextCheckNumQuery.data?.next_check_number;
    if (liveAuthenticated && typeof nextNum === "string" && nextNum.trim().length > 0) {
      setCheckNumber(nextNum.trim());
    }
  }, [liveAuthenticated, nextCheckNumQuery.data]);

  const bills = useMemo<RichBillRow[]>(() => {
    const live = extractLiveBills(billsQuery.data);
    if (live) return live;
    return liveAuthenticated
      ? []
      : DEMO_BILLS.map((b) => ({
          ...b,
          openAmount: b.status === "Paid" ? "0.00" : b.amount,
        }));
  }, [billsQuery.data, liveAuthenticated]);

  const openBills = useMemo(() => bills.filter((b) => b.status !== "Paid"), [bills]);
  const liveChecks = useMemo(() => extractLiveChecks(checksQuery.data), [checksQuery.data]);
  const coaOptions = useMemo(() => extractCoaOptions(accountsQuery.data), [accountsQuery.data]);
  useEffect(() => {
    setCheckExpenseAccount("");
  }, [activeTenant]);
  const livePos = useMemo(() => extractLivePos(posQuery.data), [posQuery.data]);
  const liveGrs = useMemo(() => Array.isArray(grsQuery.data)
    ? grsQuery.data.filter(g => g.gr_id && g.po_id && g.lines?.length)
    : [], [grsQuery.data]);
  const onlyPo = liveGrs.length && liveGrs.every(g => g.po_id === liveGrs[0].po_id) ? liveGrs[0].po_id : "";
  const landedPo = chosenPo ?? (isLiveServerConnected ? onlyPo : "PO-4418");
  const matchingReceipts = liveGrs.filter(g => g.po_id === landedPo.trim());
  const selectedReceipt = chosenReceipt === undefined && matchingReceipts.length === 1
    ? matchingReceipts[0] : matchingReceipts.find(g => g.gr_id === chosenReceipt);
  const chargeCurrency = selectedReceipt?.lines[0].extended_value.currency ?? "USD";
  const freightNum = parseDecimal(freightAmt);
  const tariffNum = parseDecimal(tariffAmt);
  const totalAdded = freightNum + tariffNum;
  const canAddCharges = caps.can_post_stock && !postingLanded && totalAdded > 0
    && freightNum >= 0 && tariffNum >= 0
    && (!isLiveServerConnected || (liveAuthenticated && selectedReceipt && !grsQuery.isError));

  useEffect(() => {
    setChosenPo(undefined);
    setChosenReceipt(undefined);
    setFreightAmt(isLiveServerConnected ? "" : "340.00");
    setTariffAmt(isLiveServerConnected ? "" : "185.00");
    setFreightVendorId("");
  }, [activeTenant, isLiveServerConnected]);

  const threshold1099Label = taxYear1099 >= 2026 ? "$2,000" : "$600";
  const irisMissingW9Ids = useMemo(
    () => (Array.isArray(irisPreviewQuery.data?.missing_w9_vendor_ids) ? (irisPreviewQuery.data.missing_w9_vendor_ids as unknown[]).map(String).filter(Boolean) : []),
    [irisPreviewQuery.data],
  );
  const parsed1099Summary = useMemo(
    () => extractLive1099Summary(summary1099Query.data, threshold1099Label, irisMissingW9Ids),
    [summary1099Query.data, threshold1099Label, irisMissingW9Ids],
  );
  const coaMetaByCode = useMemo(() => {
    const map = new Map<string, CoaOptionWithMeta>();
    for (const a of coaOptions) map.set(a.code, a);
    return map;
  }, [coaOptions]);
  const coaNameByCode = useMemo(() => {
    const map = new Map<string, string>();
    for (const a of coaOptions) map.set(a.code, a.name);
    return map;
  }, [coaOptions]);
  const formatGlLabel = (code: string): string => {
    const name = coaNameByCode.get(code);
    return name ? `${code} — ${name}` : code;
  };

  const vendors1099 = useMemo<Vendor1099Row[]>(() => {
    if (parsed1099Summary) return parsed1099Summary.reportable;
    if (liveAuthenticated) return [];
    return DEMO_BILLS.filter((b) => b.is1099).map((b) => ({
      id: b.id, vendor: b.vendor, category: b.category, amount: b.amount, boxLabel: "1099-NEC Required", w9OnFile: true,
    }));
  }, [parsed1099Summary, liveAuthenticated]);

  const belowThreshold1099 = parsed1099Summary?.belowThreshold ?? [];
  const excludedCorporate1099 = parsed1099Summary?.excludedCorporate ?? [];
  const missingW9Count = useMemo(() => vendors1099.filter((v) => !v.w9OnFile).length, [vendors1099]);
  const vendor1099Lookup = useMemo(() => {
    const forms = new Map<string, string>();
    const excluded = new Set<string>();
    for (const v of excludedCorporate1099) {
      excluded.add(v.id.toLowerCase());
      excluded.add(v.vendor.toLowerCase());
    }
    for (const v of extractMasterContacts(vendorsQuery.data)) {
      if (!v.track1099) continue;
      const lbl = formatBill1099Label(v.form1099Type) ?? "1099-NEC";
      forms.set(v.id.toLowerCase(), lbl);
      forms.set(v.name.toLowerCase(), lbl);
    }
    for (const v of [...belowThreshold1099, ...vendors1099]) {
      const lbl = formatBill1099Label(v.boxLabel) ?? formatBill1099Label(v.category) ?? "1099-NEC";
      forms.set(v.id.toLowerCase(), lbl);
      forms.set(v.vendor.toLowerCase(), lbl);
    }
    return { forms, excluded };
  }, [vendorsQuery.data, vendors1099, belowThreshold1099, excludedCorporate1099]);

  const resolveBill1099Badge = useMemo(() => {
    const isMedicalAcct = (raw: string) => {
      const code = raw.split(/\s+/)[0] ?? raw;
      const acct = coaMetaByCode.get(code);
      const nameLc = (acct?.name ?? raw).toLowerCase();
      const hintLc = (acct?.taxLineHint ?? "").toLowerCase();
      if (nameLc.includes("software") || nameLc.includes("subscription")) return false;
      return (
        nameLc.includes("veterinary") ||
        nameLc.includes("breeding & medicine") ||
        nameLc.includes("medical") ||
        nameLc.includes("health care") ||
        hintLc.includes("line 31") ||
        hintLc.includes("medical") ||
        (isAgFarm && code === "6310")
      );
    };
    const isRentAcct = (raw: string) => {
      const code = raw.split(/\s+/)[0] ?? raw;
      const acct = coaMetaByCode.get(code);
      const nameLc = (acct?.name ?? raw).toLowerCase();
      const hintLc = (acct?.taxLineHint ?? "").toLowerCase();
      return (
        code === "6240" ||
        code === "6245" ||
        nameLc.includes("cash rent") ||
        nameLc.includes("equipment rent") ||
        (nameLc.includes("machinery") && nameLc.includes("rent")) ||
        hintLc.includes("24a") ||
        hintLc.includes("24b")
      );
    };
    return (bill: RichBillRow): string | null => {
      const explicit = formatBill1099Label(bill.form1099Type);
      if (explicit) return explicit;
      const accts = [bill.category, ...(bill.lineAccounts ?? [])].filter(Boolean);
      if (accts.some(isMedicalAcct)) return "1099-MISC Box 6";
      const vKeys = [bill.vendorId?.toLowerCase(), bill.vendor.toLowerCase()].filter(Boolean) as string[];
      const vendorForm = vKeys.map((k) => vendor1099Lookup.forms.get(k)).find(Boolean) ?? null;
      const isExemptCorp = vKeys.some((k) => vendor1099Lookup.excluded.has(k));
      if (vendorForm === "1099-MISC Box 6") return vendorForm;
      if (isExemptCorp && !bill.is1099) return null;
      const hasRent = accts.some(isRentAcct);
      const hasContractorRole = accts.some((a) => coaMetaByCode.get(a.split(/\s+/)[0] ?? a)?.role === "contractors_1099");
      if (hasRent && (bill.is1099 || Boolean(vendorForm) || isAgFarm)) return "1099-MISC Box 1";
      if (vendorForm) return vendorForm;
      if (bill.is1099 || hasContractorRole) return hasRent ? "1099-MISC Box 1" : "1099-NEC";
      return null;
    };
  }, [coaMetaByCode, isAgFarm, vendor1099Lookup]);

  const checkbookCoaOptions = useMemo<CheckbookAccountOption[]>(
    () => coaOptions.filter((a) => a.active),
    [coaOptions],
  );

  const checkCategories = useMemo(
    () => checkbookCoaOptions.filter((a) => a.code !== checkBankAccount),
    [checkbookCoaOptions, checkBankAccount],
  );
  const bankAccountOptions = useMemo<CheckbookAccountOption[]>(() => {
    const filtered = checkbookCoaOptions.filter(
      (a) =>
        a.role === "bank" ||
        (a.accountType.toLowerCase().includes("asset") && a.code.startsWith("11")),
    );
    return filtered.length > 0
      ? filtered
      : [{ code: "1100", name: "Operating Checking", role: "bank", accountType: "Asset", balance: "0.00", active: true }];
  }, [checkbookCoaOptions]);

  useEffect(() => {
    if (bankAccountOptions.length > 0 && !bankAccountOptions.some((a) => a.code === checkBankAccount)) {
      setCheckBankAccount(bankAccountOptions[0].code);
    }
  }, [bankAccountOptions, checkBankAccount]);

  const selectedBillsForCheck = payingBills
    ? openBills.filter((b) => billsToPay.includes(billSelectionKey(b)))
    : [];
  const billsChanged = payingBills && selectedBillsForCheck.length !== billsToPay.length;
  const vendorBill = selectedBillsForCheck[0];
  const payeeName = payingBills ? vendorBill?.vendor ?? "" : checkPayee.trim();
  const totalAmt = payingBills
    ? selectedBillsForCheck.reduce((sum, bill) => sum + parseDecimal(bill.openAmount), 0)
    : parseDecimal(checkAmount);
  const memo = payingBills ? billMemo ?? selectedBillsForCheck.map(billReference).join(", ") : checkMemo;

  const clearBills = () => {
    setBillsToPay([]);
    setBillMemo(null);
  };
  const clearExpense = () => {
    setCheckPayee("");
    setCheckAmount("");
    setCheckMemo("");
    setCheckExpenseAccount("");
  };
  useEffect(() => {
    clearBills();
    clearExpense();
    setPayingBills(false);
  }, [activeTenant]);

  /** Prints a written check from its record; a check is written before it is printed. */
  const printWrittenCheck = async (checkId: string, checkNumber: string, stock: "preprinted" | "blank" = checkStock) => {
    const pdfRes = await bomcadApi.downloadCheckPdf(activeTenant, checkId, {
      company: activeTenantObj?.companies?.[0],
      stock,
      offset_x_mm: parsedOffsetX,
      offset_y_mm: parsedOffsetY,
    });
    triggerBlobDownload(pdfRes.blob, pdfRes.filename || `check-${checkNumber || checkId}-${stock}.pdf`);
  };

  const handleAlignmentTestPrint = async () => {
    if (!isLiveServerConnected) {
      pushToast({ tone: "info", title: `Preview alignment test (X ${parsedOffsetX}mm, Y ${parsedOffsetY}mm)` });
      return;
    }
    setPrintingAlignmentTest(true);
    try {
      const res = await bomcadApi.downloadCheckAlignmentTestPdf(activeTenant, {
        company: activeTenantObj?.companies?.[0],
        preprinted_stock: checkStock === "preprinted",
        offset_x_mm: parsedOffsetX,
        offset_y_mm: parsedOffsetY,
      });
      triggerBlobDownload(res.blob, res.filename || `check-alignment-test-${checkStock}.pdf`);
      pushToast({ tone: "ok", title: "Downloaded alignment test PDF", detail: `Offsets: X ${parsedOffsetX} mm, Y ${parsedOffsetY} mm.` });
    } catch (err) {
      reportApiError("Print alignment test check", err);
    } finally {
      setPrintingAlignmentTest(false);
    }
  };

  const reprintCheckRow = (c: LiveCheckRow, stock: "preprinted" | "blank") =>
    void printWrittenCheck(c.check_id, c.check_number, stock).catch((err) =>
      reportApiError(`Reprint check #${c.check_number}`, err),
    );

  const handleBatchPrintUnprintedChecks = async () => {
    const ids = liveChecks
      .filter((c) => c.status.toLowerCase() !== "voided" && c.status.toLowerCase() !== "cleared")
      .map((c) => c.check_id);
    if (ids.length === 0) {
      pushToast({ tone: "warn", title: "No open checks available to batch print" });
      return;
    }
    setBatchPrintingChecks(true);
    try {
      const pdfRes = await bomcadApi.batchPrintChecksPdf(activeTenant, {
        company: activeTenantObj?.companies?.[0],
        check_ids: ids,
        preprinted_stock: checkStock === "preprinted",
        draw_form_guides: checkStock === "blank",
        offset_x_mm: parsedOffsetX,
        offset_y_mm: parsedOffsetY,
      });
      triggerBlobDownload(
        pdfRes.blob,
        pdfRes.filename || `checks-batch-${todayIsoDate()}-${checkStock}.pdf`,
      );
      pushToast({
        tone: "ok",
        title: `Downloaded ${countOf(ids.length, "check")} as PDF`,
        detail: checkStock === "preprinted" ? "Pre-printed check stock layout." : "Blank check stock layout.",
      });
    } catch (err) {
      reportApiError("Batch print checks PDF", err);
    } finally {
      setBatchPrintingChecks(false);
    }
  };

  const handleWriteAndPrintCheck = async (e: React.FormEvent) => {
    e.preventDefault();
    if (writingCheck || billsChanged || (payingBills && !vendorBill)) return;
    if (new Set(selectedBillsForCheck.map(billVendorKey)).size > 1) {
      pushToast({ tone: "warn", title: "One vendor per check", detail: "Select open bills for a single vendor per check." });
      return;
    }
    if (!payingBills && !checkCategories.some((a) => a.code === checkExpenseAccount)) {
      pushToast({ tone: "warn", title: "Choose a category for this check" });
      return;
    }
    if (!payeeName.trim()) {
      pushToast({ tone: "warn", title: "Enter the name to print on the check" });
      return;
    }
    if (totalAmt <= 0) {
      pushToast({ tone: "warn", title: "Check amount must be positive" });
      return;
    }


    if (isLiveServerConnected) {
      setWritingCheck(true);
      try {
        const writeReq: WriteCheckV2Request = {
          check_number: checkNumber.trim() || undefined,
          bank_account_code: checkBankAccount,
          date: checkDate,
          payee_vendor_id: vendorBill?.vendorId,
          payee_name: payeeName,
          memo: memo.trim(),
          ...(payingBills
            ? {
                apply_to_bill_ids: selectedBillsForCheck.map((b) => b.id),
                apply_to_bills: selectedBillsForCheck.map((b) => ({
                  bill_id: b.id,
                  amount: parseDecimal(b.openAmount).toFixed(2),
                })),
                lines: [],
              }
            : {
                lines: [
                  {
                    account_code: checkExpenseAccount,
                    amount: totalAmt.toFixed(2),
                    memo: memo.trim() || `Check #${checkNumber} to ${payeeName}`,
                  },
                ],
              }),
        };

        const written = await bomcadApi.booksOp<Record<string, unknown>>(
          activeTenant,
          "books.checks.write",
          writeReq as unknown as Record<string, unknown>,
        );
        const writtenCheckId =
          typeof written.check_id === "string" ? written.check_id : undefined;
        const writtenCheckNum = String(written.check_number ?? checkNumber);

        await Promise.all([
          queryClient.invalidateQueries({ queryKey: ["books-checks", activeTenant] }),
          queryClient.invalidateQueries({ queryKey: ["books-checks-next-number", activeTenant] }),
          queryClient.invalidateQueries({ queryKey: ["books-bills", activeTenant] }),
          queryClient.invalidateQueries({ queryKey: ["statements", activeTenant] }),
          queryClient.invalidateQueries({ queryKey: ["overview", activeTenant] }),
        ]);

        if (payingBills) clearBills();
        else clearExpense();
        try {
          if (writtenCheckId) await printWrittenCheck(writtenCheckId, writtenCheckNum);
        } catch {
          pushToast({
            tone: "warn",
            title: `Check ${writtenCheckNum} saved. The PDF didn’t download.`,
            detail: "Choose Print PDF under Checks written to print the saved check.",
          });
          return;
        }
        pushToast({
          tone: "ok",
          title: `Wrote check ${writtenCheckNum} to ${payeeName} for ${formatMoney(totalAmt)}`,
          detail: payingBills ? `Paid ${countOf(selectedBillsForCheck.length, "bill")}.` : undefined,
        });
      } catch (err) {
        reportApiError(`Write check #${checkNumber}`, err);
      } finally {
        setWritingCheck(false);
      }
      return;
    }

    pushToast({ tone: "info", title: "Not saved", detail: "Bomcad isn't connected to your company." });
  };

  const handleVoidCheck = async (chk: LiveCheckRow, voidDate: string, reason: string): Promise<boolean> => {
    if (!isLiveServerConnected) return true;
    try {
      await bomcadApi.booksOp(activeTenant, "books.checks.void", { check_id: chk.check_id, void_date: voidDate, reason });
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["books-checks", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["books-bills", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["finance-journal", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["statements", activeTenant] }),
      ]);
      pushToast({ tone: "warn", title: `Voided Check #${chk.check_number}`, detail: `Marked void on ${voidDate} and posted reversal journal entry.` });
      return true;
    } catch (err) {
      reportApiError(`Void check #${chk.check_number}`, err);
      return false;
    }
  };

  const handleApplyLandedCost = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!canAddCharges) return;
    if (isLiveServerConnected && selectedReceipt) {
      const charges: LandedCostCharge[] = [];
      const stamp = Date.now().toString();
      if (freightNum > 0) {
        charges.push({
          id: `LC-FRT-${stamp}`,
          cost_type: "freight",
          description: `Inbound Freight & Brokerage (${landedPo})`,
          amount: { amount: freightNum.toFixed(2), currency: chargeCurrency },
          basis: allocationBasis,
          ...(freightVendorId.trim() ? { vendor_id: freightVendorId.trim() } : {}),
        });
      }
      if (tariffNum > 0) {
        charges.push({
          id: `LC-TAR-${stamp}`,
          cost_type: dutyCostType,
          description: `Customs Duty / Tariff (${landedPo})`,
          amount: { amount: tariffNum.toFixed(2), currency: chargeCurrency },
          basis: allocationBasis,
          ...(freightVendorId.trim() ? { vendor_id: freightVendorId.trim() } : {}),
        });
      }
      const payload: LandedCostRequest = {
        company: activeTenantObj?.companies?.[0],
        po_id: landedPo.trim(),
        gr_id: selectedReceipt.gr_id,
        posting_date: todayIsoDate(),
        charges,
      };

      setPostingLanded(true);
      try {
        await bomcadApi.postLandedCost(activeTenant, payload);
        setFreightAmt("");
        setTariffAmt("");
        await Promise.all([
          queryClient.invalidateQueries({ queryKey: ["ledger-stock", activeTenant] }),
          queryClient.invalidateQueries({ queryKey: ["books-po-receipts", activeTenant] }),
          queryClient.invalidateQueries({ queryKey: ["statements", activeTenant] }),
        ]);
        pushToast({
          tone: "ok",
          title: `Capitalized ${formatMoney(totalAdded, chargeCurrency)} landed cost onto ${landedPo}`,
          detail: `Spread by ${allocationBasis.replace("_", " ")} across the received inventory.`,
        });
      } catch (err) {
        reportApiError(`Landed cost on ${landedPo}`, err);
      } finally {
        setPostingLanded(false);
      }
      return;
    }

    pushToast({
      tone: "ok",
      title: `Capitalized ${formatMoney(totalAdded, chargeCurrency)} landed cost onto ${landedPo}`,
      detail: "Allocated proportionally across received bar stock inventory layers.",
    });
  };

  const handleDownload1099Iris = async (format: "csv" | "xml") => {
    const taxYear = taxYear1099;
    if (payerEinMissing) {
      pushToast({
        tone: "warn",
        title: "Federal EIN required before downloading IRS 1099-IRIS files",
        detail: "Open Company Tax Info to enter your Payer EIN and mailing address.",
      });
      setCompanyTaxModalOpen(true);
      return;
    }
    if (!isLiveServerConnected) {
      pushToast({
        tone: "info",
        title: `Prepared IRS 1099 IRIS ${format.toUpperCase()} (${taxYear})`,
        detail: "Connect to your workspace to generate an IRS 1099 IRIS file.",
      });
      return;
    }
    setExportingIris(true);
    try {
      const res = await bomcadApi.export1099IrisFinance(activeTenant, {
        company: activeTenantObj?.companies?.[0],
        tax_year: taxYear,
        format,
        preview: false,
      });
      const content = String(
        format === "xml"
          ? (res.xml_content || res.content || "")
          : (res.csv_content || res.content || ""),
      );
      const mime = format === "xml" ? "application/xml" : "text/csv";
      triggerBlobDownload(new Blob([content], { type: mime }), `iris-1099-${taxYear}.${format}`);
      const reportableCount = Number(
        res.reportable_count ?? Number(res.nec_count ?? 0) + Number(res.misc_count ?? 0),
      );
      const missingW9Ids = Array.isArray(res.missing_w9_vendor_ids)
        ? (res.missing_w9_vendor_ids as unknown[]).map((id) => String(id)).filter(Boolean)
        : [];
      const vendorNameById = new Map(
        extractMasterContacts(vendorsQuery.data).map((v) => [v.id, v.name] as const),
      );
      const missingW9Names = missingW9Ids.map((id) => vendorNameById.get(id) ?? id);
      if (missingW9Ids.length > 0) {
        pushToast({
          tone: "warn",
          title: `Downloaded IRS 1099 IRIS ${format.toUpperCase()} (${taxYear}) — ${countOf(missingW9Ids.length, "vendor")} missing a W-9`,
          detail: `${countOf(reportableCount, "reportable vendor")} included. Missing W-9 on file for: ${missingW9Names.join(", ")}.`,
        });
      } else {
        pushToast({
          tone: "ok",
          title: `Downloaded IRS 1099 IRIS ${format.toUpperCase()} (${taxYear})`,
          detail: `${countOf(reportableCount, "reportable vendor")} exported from your company records.`,
        });
      }
    } catch (err) {
      reportApiError("Download 1099 IRIS export", err);
    } finally {
      setExportingIris(false);
    }
  };

  const billColumns = useMemo<ColumnDef<RichBillRow, unknown>[]>(
    () => [
      {
        accessorKey: "vendor",
        header: "Vendor",
        cell: ({ row }) => {
          const form1099 = resolveBill1099Badge(row.original);
          const ref = row.original.poRef && row.original.poRef !== "—" ? row.original.poRef : "";
          const category = coaNameByCode.get(row.original.category) ?? "";
          const detail = [category, ref, form1099].filter(Boolean).join(" · ");
          return (
            <div>
              <div className="cell-focal">{row.original.vendor}</div>
              {detail && (
                <div className="cell-muted" data-testid={form1099 ? `bill-1099-badge-${row.original.id}` : undefined}>
                  {detail}
                </div>
              )}
            </div>
          );
        },
      },
      {
        accessorKey: "dueDate",
        header: "Due",
        cell: ({ row }) => (
          <span className="num">{row.original.dueDate ? formatShortDate(row.original.dueDate, true) : "—"}</span>
        ),
      },
      {
        accessorKey: "amount",
        header: "Amount",
        meta: { align: "right" },
        cell: ({ row }) => <span className="money">{formatMoney(row.original.amount)}</span>,
      },
      {
        accessorKey: "status",
        header: "Status",
        cell: ({ row }) => {
          const b = row.original;
          const pastDue = b.status !== "Paid" && Boolean(b.dueDate) && b.dueDate < todayIsoDate();
          return (
            <span className={`status-signal ${b.status === "Paid" ? "ok" : pastDue ? "err" : "neutral"}`}>
              <span className="dot" />
              <span>{b.status === "Paid" ? "Paid" : pastDue ? "Past due" : "Open"}</span>
            </span>
          );
        },
      },
      {
        id: "actions",
        header: "",
        meta: { align: "right" },
        cell: ({ row }) => {
          const b = row.original;
          if (b.status === "Paid") return null;
          return (
            <RowActionMenu
              menuLabel={`Actions for the ${b.vendor} bill`}
              primary={{
                label: "Pay bill",
                disabled: !caps.can_post_journal,
                onClick: () =>
                  setPayBillTarget({
                    id: b.id,
                    vendor: b.vendor,
                    vendorId: b.vendorId,
                    amount: b.openAmount,
                  }),
              }}
            />
          );
        },
      },
    ],
    [caps.can_post_journal, coaNameByCode, resolveBill1099Badge],
  );

  return (
    <>
      <div className="page-header">
        <div className="page-header-left">
          <h1 className="page-title">Money Out</h1>
        </div>
        {caps.can_post_journal && (
          <div className="page-actions">
            <button
              type="button"
              className="btn btn-primary"
              onClick={() => setNewBillOpen(true)}
              data-testid="new-vendor-bill-btn"
            >
              <Plus size={13} />
              <span>New bill</span>
            </button>
          </div>
        )}
      </div>

      <div className="subtabs" role="tablist">
        <button
          type="button"
          className={`subtab${subtab === "bills" ? " active" : ""}`}
          onClick={() => setSubtab("bills")}
        >
          <Receipt size={13} />
          <span>Bills &amp; receipts</span>
        </button>
        <button
          type="button"
          className={`subtab${subtab === "checks" ? " active" : ""}`}
          onClick={() => setSubtab("checks")}
          data-testid="tab-checks"
        >
          <Printer size={13} />
          <span>Checks</span>
        </button>
        <button
          type="button"
          className={`subtab${subtab === "vendors" ? " active" : ""}`}
          onClick={() => setSubtab("vendors")}
          data-testid="tab-vendors-payees"
        >
          <Users size={13} />
          <span>Vendors</span>
        </button>
        {showLandedCostTab && (
          <button
            type="button"
            className={`subtab${subtab === "landed" ? " active" : ""}`}
            onClick={() => setSubtab("landed")}
            data-testid="tab-pos-landed-cost"
          >
            <Truck size={13} />
            <span>POs &amp; landed cost</span>
          </button>
        )}
        <button
          type="button"
          className={`subtab${subtab === "1099" ? " active" : ""}`}
          onClick={() => setSubtab("1099")}
          data-testid="tab-1099-summary"
        >
          <Download size={13} />
          <span>1099s</span>
        </button>
      </div>

      {subtab === "bills" && (
        <div style={{ display: "flex", flexDirection: "column", gap: 14 }}>
          <div className="card">
            <div className="card-header">
              <h2 className="card-title">Bills</h2>
              <div className="card-header-side">
                {openBills.length > 0 && (
                  <span className="cell-muted">
                    {countOf(openBills.length, "bill")} to pay ·{" "}
                    {formatMoney(openBills.reduce((sum, b) => sum + parseDecimal(b.openAmount), 0))}
                  </span>
                )}
                {caps.can_post_journal && (
                  <button
                    type="button"
                    className="btn"
                    onClick={() => setNachaModalOpen(true)}
                    data-testid="open-nacha-btn"
                  >
                    <Landmark size={13} />
                    <span>ACH payment file</span>
                  </button>
                )}
              </div>
            </div>
            <DataTable
              data={bills}
              columns={billColumns}
              getRowId={(r) => r.id}
              selectedId={selectedId}
              onSelectRow={(bill) => {
                setSelectedId(bill.id);
                inspect({
                  id: bill.id,
                  kind: "Vendor Bill",
                  area: "books",
                  title: bill.vendor,
                  status: {
                    label: bill.status,
                    tone: bill.status === "Paid" ? "green" : "orange",
                  },
                  deepLink: `bomcad://${activeTenant}/books/bills/${bill.id}`,
                  sections: [
                    {
                      title: "Payable Details",
                      items: [
                        { label: "Amount", value: formatMoney(bill.amount), mono: true },
                        { label: "Open Balance", value: formatMoney(bill.openAmount), mono: true },
                        { label: "GL Expense / Asset", value: formatGlLabel(bill.category), mono: true },
                        { label: "PO Reference", value: bill.poRef, mono: true },
                        { label: "1099 Form", value: resolveBill1099Badge(bill) ?? "Not reportable" },
                        { label: "Due Date", value: bill.dueDate, mono: true },
                      ],
                    },
                  ],
                });
              }}
              searchPlaceholder="Search vendor bills…"
            />
          </div>

          <ReceiptInboxPanel coaAccounts={coaOptions} />
        </div>
      )}

      {subtab === "checks" && (
        <div style={{ display: "flex", flexDirection: "column", gap: 14 }}>
          <form className="card" onSubmit={(e) => void handleWriteAndPrintCheck(e)}>
            <div className="card-header">
              <h2 className="card-title">Write a check</h2>
            </div>
            <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 12 }}>
              <div className="segmented" role="group" aria-label="Check for" style={{ alignSelf: "flex-start" }}>
                <button type="button" className={!payingBills ? "active" : ""} aria-pressed={!payingBills}
                  onClick={() => setPayingBills(false)}>New expense</button>
                <button type="button" className={payingBills ? "active" : ""} aria-pressed={payingBills}
                  onClick={() => setPayingBills(true)}>Pay bills ({openBills.length})</button>
              </div>
              <div className="form-grid">
                <div className="field">
                  <label htmlFor="chk-bank">Pay from</label>
                  <select id="chk-bank" className="select mono" value={checkBankAccount} onChange={(e) => setCheckBankAccount(e.target.value)} data-testid="money-out-check-bank-select">
                    {bankAccountOptions.map((acct) => (
                      <option key={acct.code} value={acct.code}>{acct.code} — {acct.name}</option>
                    ))}
                  </select>
                </div>
                <div className="field">
                  <label htmlFor="chk-num">Check number</label>
                  <input id="chk-num" className="input mono" value={checkNumber} onChange={(e) => setCheckNumber(e.target.value)} />
                </div>
                <div className="field">
                  <label htmlFor="chk-date">Date</label>
                  <input id="chk-date" type="date" className="input mono" value={checkDate} onChange={(e) => setCheckDate(e.target.value)} />
                </div>
                <div className="field">
                  <label htmlFor="chk-stock">Check Stock</label>
                  <select id="chk-stock" className="select" value={checkStock} onChange={(e) => setCheckStock(e.target.value === "preprinted" ? "preprinted" : "blank")} data-testid="money-out-check-stock-select">
                    <option value="preprinted">Pre-printed checks</option>
                    <option value="blank">Blank check stock</option>
                  </select>
                </div>
              </div>
              {payingBills ? (
                <div className="check-bills">
                  {billsChanged && (
                    <div role="alert">
                      The open bills changed. <button type="button" className="btn" onClick={clearBills}>Choose bills again</button>
                    </div>
                  )}
                  {!openBills.length && <span className="cell-muted">No bills to pay.</span>}
                  {openBills.map((b) => {
                    const key = billSelectionKey(b);
                    const checked = billsToPay.includes(key);
                    const otherVendor = vendorBill && billVendorKey(b) !== billVendorKey(vendorBill);
                    return (
                      <label key={key}>
                        <input
                          type="checkbox"
                          checked={checked}
                          disabled={otherVendor || billsChanged}
                          data-testid={`check-bill-checkbox-${b.id}`}
                          onChange={() => {
                            setBillMemo(null);
                            setBillsToPay((prev) => checked ? prev.filter((k) => k !== key) : [...prev, key]);
                          }}
                        />
                        <span>
                          <strong>{b.vendor}</strong>
                          <span className="cell-muted">{billReference(b)}{b.dueDate && ` · due ${formatShortDate(b.dueDate)}`}</span>
                        </span>
                        <span className="money">{formatMoney(b.openAmount)}</span>
                      </label>
                    );
                  })}
                  {vendorBill && !billsChanged && (
                    <div role="status">
                      <span>Pay {payeeName}</span>
                      <strong className="money">{formatMoney(totalAmt)}</strong>
                    </div>
                  )}
                </div>
              ) : (
                <div className="form-grid">
                  <div className="field">
                    <label htmlFor="chk-payee">Pay to the order of</label>
                    <input id="chk-payee" className="input" placeholder={profileCfg.copy.moneyOutDefaultPayeePlaceholder} value={checkPayee} onChange={(e) => setCheckPayee(e.target.value)} required />
                  </div>
                  <div className="field">
                    <label htmlFor="chk-amt">Amount</label>
                    <input id="chk-amt" className="input mono num" inputMode="decimal" value={checkAmount} onChange={(e) => setCheckAmount(e.target.value)} required />
                  </div>
                  <div className="field">
                    <label htmlFor="chk-exp-gl">Category account</label>
                    <AccountSearchSelect
                      id="chk-exp-gl"
                      value={checkExpenseAccount}
                      accounts={checkCategories}
                      onChange={setCheckExpenseAccount}
                      required
                    />
                  </div>
                </div>
              )}
              {(!payingBills || (vendorBill && !billsChanged)) && (
                <div className="field">
                  <label htmlFor="chk-memo">Memo</label>
                  <input id="chk-memo" className="input" placeholder="Invoice reference or payment memo"
                    value={memo}
                    onChange={(e) => payingBills ? setBillMemo(e.target.value) : setCheckMemo(e.target.value)} />
                </div>
              )}
              <details className="check-alignment">
                <summary>Print alignment</summary>
                <div className="form-grid">
                  <div className="field">
                    <label htmlFor="chk-offset-x">Offset X (mm)</label>
                    <input id="chk-offset-x" type="number" step="0.5" min="-25" max="25" className="input mono num" value={checkOffsetX} onChange={(e) => { setCheckOffsetX(e.target.value); try { localStorage.setItem("bomcad.checkOffsetX", e.target.value); } catch { /* ignore */ } }} data-testid="money-out-offset-x-input" />
                  </div>
                  <div className="field">
                    <label htmlFor="chk-offset-y">Offset Y (mm)</label>
                    <input id="chk-offset-y" type="number" step="0.5" min="-25" max="25" className="input mono num" value={checkOffsetY} onChange={(e) => { setCheckOffsetY(e.target.value); try { localStorage.setItem("bomcad.checkOffsetY", e.target.value); } catch { /* ignore */ } }} data-testid="money-out-offset-y-input" />
                  </div>
                </div>
                <button
                  type="button"
                  className="btn"
                  disabled={printingAlignmentTest}
                  onClick={() => void handleAlignmentTestPrint()}
                  data-testid="money-out-check-alignment-test-btn"
                >
                  <Printer size={12} />
                  <span>{printingAlignmentTest ? "Preparing…" : "Print alignment test"}</span>
                </button>
              </details>
              <div>
                <button
                  type="submit"
                  className="btn btn-primary"
                  disabled={writingCheck || !caps.can_post_journal || billsChanged || (payingBills && !vendorBill)}
                  data-testid="write-print-check-btn"
                >
                  <Printer size={13} />
                  <span>{writingCheck ? "Writing check…" : "Write and print check"}</span>
                </button>
              </div>
            </div>
          </form>

          {liveAuthenticated && (
            <div className="card">
              <div className="card-header">
                <h2 className="card-title">Checks written</h2>
                <button
                  type="button"
                  className="btn"
                  disabled={batchPrintingChecks || liveChecks.length === 0}
                  onClick={() => void handleBatchPrintUnprintedChecks()}
                  data-testid="money-out-batch-print-btn"
                >
                  <Printer size={12} />
                  <span>{batchPrintingChecks ? "Preparing…" : "Print unprinted checks"}</span>
                </button>
              </div>
              <div className="table-wrap">
                <table className="data-table stack-on-phone">
                  <thead>
                    <tr>
                      <th>Check</th>
                      <th>Date</th>
                      <th>Payee</th>
                      <th>Account</th>
                      <th className="align-right">Amount</th>
                      <th>Status</th>
                      <th className="align-right">Actions</th>
                    </tr>
                  </thead>
                  <tbody>
                    {liveChecks.length === 0 ? (
                      <tr>
                        <td
                          colSpan={7}
                          style={{ textAlign: "center", color: "var(--text-muted)", padding: 14 }}
                        >
                          No checks written yet.
                        </td>
                      </tr>
                    ) : (
                      liveChecks.map((c) => (
                        <tr key={c.check_id}>
                          <td className="num" data-label="Check">{c.check_number}</td>
                          <td className="num date-cell" data-label="Date">{formatShortDate(c.date, true)}</td>
                          <td className="lead-on-phone">{c.payee_name}</td>
                          <td data-label="Account">{formatGlLabel(c.bank_account_code)}</td>
                          <td className="align-right money" data-label="Amount">{formatMoney(c.total_amount)}</td>
                          <td data-label="Status">
                            <span className={`status-signal ${c.status === "voided" ? "err" : c.status === "cleared" ? "ok" : "neutral"}`}>
                              <span className="dot" />
                              <span>{formatStatusLabel(c.status)}</span>
                            </span>
                          </td>
                          <td className="align-right row-actions">
                            <RowActionMenu
                              menuLabel={`Actions for check #${c.check_number}`}
                              primary={{ label: "Print PDF", onClick: () => reprintCheckRow(c, checkStock) }}
                              overflow={[
                                { label: "Print Check (Pre-Printed)", onClick: () => reprintCheckRow(c, "preprinted") },
                                { label: "Print Check (Blank Stock)", onClick: () => reprintCheckRow(c, "blank") },
                                ...(c.status !== "voided"
                                  ? [{
                                      label: "Void Check", tone: "danger" as const, dividerBefore: true, disabled: !caps.can_post_journal,
                                      onClick: () => setVoidCheckTarget({
                                        mode: "void_check", label: `Check #${c.check_number} — ${c.payee_name}`, entryDate: c.date, amount: c.total_amount,
                                        defaultReason: "Voided check", onConfirm: (d, r) => handleVoidCheck(c, d, r),
                                      }),
                                    }]
                                  : []),
                              ]}
                            />
                          </td>
                        </tr>
                      ))
                    )}
                  </tbody>
                </table>
              </div>
            </div>
          )}
        </div>
      )}

      {subtab === "vendors" && (
        <ContactsBookPanel kind="vendors" title="Vendors" />
      )}

      {subtab === "landed" && showLandedCostTab && (
        <div style={{ display: "flex", flexDirection: "column", gap: 14 }}>
          <form className="card" onSubmit={(e) => void handleApplyLandedCost(e)}>
            <div className="card-header">
              <h2 className="card-title">Freight and duty on received goods</h2>
                {(caps.can_manage_procurement || caps.can_post_journal) && (
                  <div style={{ display: "flex", gap: 6 }}>
                    <button
                      type="button"
                      className="btn"
                      onClick={() => setPoModalMode("create")}
                    >
                      <Plus size={12} />
                      <span>New PO</span>
                    </button>
                    <button
                      type="button"
                      className="btn"
                      onClick={() => setPoModalMode("receive")}
                    >
                      <Truck size={12} />
                      <span>Receive PO</span>
                    </button>
                  </div>
                )}
            </div>
            <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 12 }}>
              <datalist id="live-po-list">
                {livePos.map((p) => (
                  <option key={p.po_id} value={p.po_id}>
                    {p.po_id} — {p.vendor_name}
                  </option>
                ))}
              </datalist>
              <div className="form-grid">
                <div className="field">
                  <label htmlFor="lc-po">Purchase Order</label>
                  <input id="lc-po" list="live-po-list" className="input mono" value={landedPo} onChange={(e) => {
                    setChosenPo(e.target.value);
                    setChosenReceipt(undefined);
                  }} required />
                </div>
                <div className="field" onChangeCapture={() => setChosenReceipt("")}>
                  <label htmlFor="lc-gr">Goods received</label>
                  <SearchSelect
                    id="lc-gr"
                    key={landedPo}
                    value={isLiveServerConnected ? selectedReceipt?.gr_id ?? "" : "GR-4418"}
                    onChange={setChosenReceipt}
                    options={matchingReceipts.map(receipt => {
                      const { label, detail, amount } = receiptLabels(receipt);
                      return { value: receipt.gr_id, label, detail, aside: amount };
                    })}
                    placeholder={landedPo ? "Choose a receipt…" : "Choose a purchase order first"}
                    emptyText="No inventory receipts for this purchase order"
                    required
                    disabled={!landedPo || grsQuery.isError}
                    testId="landed-goods-receipt"
                  />
                </div>
              </div>
              {liveAuthenticated && (grsQuery.isError ? (
                  <div role="alert">Couldn’t load inventory receipts. <button type="button" className="btn" onClick={() => void grsQuery.refetch()}>Retry</button></div>
                ) : grsQuery.isLoading ? <div role="status">Loading inventory receipts…</div>
                  : !liveGrs.length || (landedPo && !matchingReceipts.length)
                    ? <div role="status">No inventory receipts{landedPo ? " for this purchase order" : ""}.</div> : null)}
              <div className="form-grid">
                <div className="field">
                  <label htmlFor="lc-freight">Freight & Brokerage ({chargeCurrency})</label>
                  <input id="lc-freight" type="number" min="0" step="0.01" className="input mono num" value={freightAmt} onChange={(e) => setFreightAmt(e.target.value)} />
                </div>
                <div className="field">
                  <label htmlFor="lc-tariff">Customs Duty / Tariff ({chargeCurrency})</label>
                  <input id="lc-tariff" type="number" min="0" step="0.01" className="input mono num" value={tariffAmt} onChange={(e) => setTariffAmt(e.target.value)} />
                </div>
                <div className="field">
                  <label htmlFor="lc-duty-type">Duty Classification</label>
                  <select id="lc-duty-type" className="select" value={dutyCostType} onChange={(e) => setDutyCostType(e.target.value === "customs_duty" ? "customs_duty" : "tariff")}>
                    <option value="tariff">Section 301 / Import Tariff</option>
                    <option value="customs_duty">Customs Duty</option>
                  </select>
                </div>
                <div className="field">
                  <label htmlFor="lc-basis">Allocation Basis</label>
                  <select id="lc-basis" className="select" value={allocationBasis} onChange={(e) => setAllocationBasis(e.target.value as AllocationBasis)}>
                    <option value="by_value">Proportional by Line Value</option>
                    <option value="by_quantity">Proportional by Quantity</option>
                    <option value="by_weight">Proportional by Weight (kg)</option>
                  </select>
                </div>
              </div>
              <ContactPickerField
                kind="vendors"
                label="Carrier / broker (optional)"
                selectedId={freightVendorId}
                testId="landed-carrier-picker"
                onSelect={(vendor) => setFreightVendorId(vendor.id)}
              />
              <div>
                <button type="submit" className="btn btn-primary" data-testid="capitalize-landed-cost-btn"
                  disabled={!canAddCharges}>
                  {postingLanded ? "Allocating…" : canAddCharges
                    ? `Add ${formatMoney(totalAdded, chargeCurrency)} to inventory` : "Add charges to inventory"}
                </button>
              </div>
            </div>
          </form>

          {liveAuthenticated && liveGrs.length > 0 && (
            <div className="card">
              <div className="card-header">
                <h2 className="card-title">
                  Inventory receipts ({liveGrs.length})
                </h2>
              </div>
              <div className="table-wrap">
                <table className="data-table stack-on-phone">
                  <thead>
                    <tr>
                      <th>Date</th>
                      <th>PO #</th>
                      <th>Receipt</th>
                      <th>Part</th>
                      <th className="align-right">Qty</th>
                      <th className="align-right">Goods value</th>
                    </tr>
                  </thead>
                  <tbody>
                    {liveGrs.map(g => {
                      const { parts, quantities, amount } = receiptLabels(g);
                      return (
                        <tr key={JSON.stringify([g.po_id, g.gr_id])} className={g === selectedReceipt ? "selected" : ""}>
                          <td className="date-cell">{formatShortDate(g.receipt_date, true)}</td>
                          <td data-label="PO #" className="mono">{g.po_id}</td>
                          <td data-label="Receipt">
                            <button className="btn" type="button" onClick={() => {
                              setChosenPo(g.po_id);
                              setChosenReceipt(g.gr_id);
                            }}>{g.gr_id}</button>
                          </td>
                          <td data-label="Part" className="mono">{parts}</td>
                          <td data-label="Qty" className="align-right mono num">{quantities}</td>
                          <td data-label="Goods value" className="align-right money">{amount}</td>
                        </tr>
                      );
                    })}
                  </tbody>
                </table>
              </div>
            </div>
          )}
        </div>
      )}

      {subtab === "1099" && (
        <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
          {payerEinMissing && (
            <div className="banner banner-warn" data-testid="iris-missing-ein-warning" style={{ justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: 10 }}>
              <div style={{ display: "flex", alignItems: "center", gap: 10 }}>
                <AlertTriangle size={16} style={{ color: "var(--status-orange)", flexShrink: 0 }} />
                <div>
                  <strong>Payer Federal EIN is missing</strong> — add your {isAgFarm ? "farm" : "company"} EIN and mailing address before filing IRS 1099-IRIS returns.
                </div>
              </div>
              <button type="button" className="btn btn-primary" onClick={() => setCompanyTaxModalOpen(true)} data-testid="iris-open-company-tax-btn">
                <Building2 size={13} />
                <span>Enter {isAgFarm ? "Farm" : "Company"} Tax Info</span>
              </button>
            </div>
          )}

          {missingW9Count > 0 && (
            <div className="banner banner-warn" data-testid="1099-missing-w9-warning" style={{ justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: 10 }}>
              <div style={{ display: "flex", alignItems: "center", gap: 10 }}>
                <AlertTriangle size={16} style={{ color: "var(--status-orange)", flexShrink: 0 }} />
                <div>
                  <strong>{countOf(missingW9Count, "payee")} missing a W-9</strong> — collect TIN/EIN and entity type for payees at or above {threshold1099Label} before filing {taxYear1099} 1099s.
                </div>
              </div>
              {(caps.can_manage_finance_master || caps.can_post_journal) && (
                <button type="button" className="btn" onClick={() => setW9ModalOpen(true)} data-testid="1099-missing-w9-add-btn">
                  <UserCheck size={12} />
                  <span>Add Vendor W-9</span>
                </button>
              )}
            </div>
          )}

          <div className="card">
            <div className="card-header" style={{ flexWrap: "wrap", gap: 8 }}>
              <h2 className="card-title" data-testid="1099-summary-heading">
                IRS 1099-NEC / 1099-MISC Contractors ({taxYear1099} · ≥ {threshold1099Label} Threshold)
              </h2>
              <div style={{ display: "flex", gap: 6, flexWrap: "wrap", alignItems: "center" }}>
                <TaxYearSelect value={taxYear1099} onChange={setTaxYear1099} ariaLabel="1099 Tax Year" testId="tax-year-1099-select" />
                {(caps.can_manage_finance_master || caps.can_post_journal) && (
                  <>
                    <button type="button" className="btn" onClick={() => setCompanyTaxModalOpen(true)} data-testid="1099-company-tax-info-btn">
                      <Building2 size={12} />
                      <span>{isAgFarm ? "Farm Tax Info" : "Company Tax Info"}</span>
                    </button>
                    <button type="button" className="btn" onClick={() => setW9ModalOpen(true)} data-testid="add-vendor-w9-btn">
                      <UserCheck size={12} />
                      <span>Vendor W-9 Profile</span>
                    </button>
                  </>
                )}
                {caps.can_export_financials && (
                  <>
                    <button
                      type="button"
                      className="btn btn-primary"
                      disabled={exportingIris || payerEinMissing}
                      title={payerEinMissing ? "Enter your Payer Federal EIN in Tax Info before exporting IRS 1099-IRIS CSV." : undefined}
                      onClick={() => void handleDownload1099Iris("csv")}
                      data-testid="download-1099-iris-csv-btn"
                    >
                      <Download size={12} />
                      <span>Download 1099 IRIS CSV</span>
                    </button>
                    <button
                      type="button"
                      className="btn"
                      disabled={exportingIris || payerEinMissing}
                      title={payerEinMissing ? "Enter your Payer Federal EIN in Tax Info before exporting IRS 1099-IRIS XML." : undefined}
                      onClick={() => void handleDownload1099Iris("xml")}
                      data-testid="download-1099-iris-xml-btn"
                    >
                      <Download size={12} />
                      <span>IRIS XML</span>
                    </button>
                  </>
                )}
              </div>
            </div>
            <div className="table-wrap">
              <table className="data-table stack-on-phone">
                <thead>
                  <tr>
                    <th>Vendor</th>
                    <th>Category</th>
                    <th>W-9 Status</th>
                    <th className="align-right">YTD Reportable</th>
                    <th>Filing Status</th>
                  </tr>
                </thead>
                <tbody>
                  {vendors1099.length === 0 ? (
                    <tr>
                      <td colSpan={5} style={{ textAlign: "center", color: "var(--text-muted)", padding: 16 }}>
                        No reportable 1099 contractors recorded for tax year {taxYear1099}.
                      </td>
                    </tr>
                  ) : (
                    vendors1099.map((v) => (
                      <tr key={v.id}>
                        <td>
                          <div style={{ fontWeight: 600 }}>{v.vendor}</div>
                          {v.tin ? (
                            <div className="mono" style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>TIN/EIN: {v.tin}</div>
                          ) : v.unprofiled ? (
                            <div style={{ fontSize: "var(--text-xs)", color: "var(--status-orange)" }}>Unprofiled payee — W-9 required</div>
                          ) : null}
                        </td>
                        <td data-label="Category" className="mono">{v.category}</td>
                        <td data-label="W-9 Status">
                          <span className={`status-signal ${v.w9OnFile ? "ok" : "err"}`} data-testid={`w9-status-${v.id}`}>
                            <span className="dot" />
                            <span>{v.w9OnFile ? "W-9 on file" : "Missing W-9"}</span>
                          </span>
                        </td>
                        <td data-label="YTD Reportable" className="align-right money">{formatMoney(v.amount)}</td>
                        <td data-label="Filing Status">{v.boxLabel}</td>
                      </tr>
                    ))
                  )}
                </tbody>
              </table>
            </div>
          </div>

          {belowThreshold1099.length > 0 && (
            <div className="card" data-testid="1099-below-threshold-table">
              <div className="card-header">
                <h2 className="card-title" data-testid="1099-below-threshold-heading">
                  Below {threshold1099Label} Reporting Threshold ({belowThreshold1099.length})
                </h2>
                <span className="cell-muted">No 1099 needed</span>
              </div>
              <div className="table-wrap">
                <table className="data-table stack-on-phone">
                  <thead>
                    <tr>
                      <th>Vendor</th>
                      <th>W-9 Status</th>
                      <th className="align-right">Cash / Check / ACH</th>
                      <th className="align-right">Card / 1099-K Excluded</th>
                    </tr>
                  </thead>
                  <tbody>
                    {belowThreshold1099.map((v) => (
                      <tr key={`below-${v.id}`}>
                        <td style={{ fontWeight: 550 }}>{v.vendor}</td>
                        <td data-label="W-9 Status">
                          <span className={`status-signal ${v.w9OnFile ? "ok" : "warn"}`}>
                            <span className="dot" />
                            <span>{v.w9OnFile ? "W-9 on file" : "Missing W-9"}</span>
                          </span>
                        </td>
                        <td data-label="Cash / Check / ACH" className="align-right money">{formatMoney(v.amount)}</td>
                        <td data-label="Card / 1099-K Excluded" className="align-right money">
                          {formatMoney(v.excludedCardAmount ?? "0.00")}
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            </div>
          )}

          {excludedCorporate1099.length > 0 && (
            <div className="card" data-testid="1099-excluded-corporate-table">
              <div className="card-header">
                <h2 className="card-title">
                  Excluded Corporate Vendors ({excludedCorporate1099.length})
                </h2>
                <span className="cell-muted">Corporations don't get 1099s</span>
              </div>
              <div className="table-wrap">
                <table className="data-table stack-on-phone">
                  <thead>
                    <tr>
                      <th>Vendor</th>
                      <th>Entity Type</th>
                      <th className="align-right">YTD Paid</th>
                      <th>Exemption Reason</th>
                    </tr>
                  </thead>
                  <tbody>
                    {excludedCorporate1099.map((v) => (
                      <tr key={`corp-${v.id}`}>
                        <td style={{ fontWeight: 550 }}>{v.vendor}</td>
                        <td data-label="Entity Type">{formatEntityTypeLabel(v.entityType)}</td>
                        <td data-label="YTD Paid" className="align-right money">{formatMoney(v.amount)}</td>
                        <td data-label="Exemption Reason" style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                          {v.exclusionReason || "Exempt corporate entity (non-attorney / non-medical)"}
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

      {/* Transactional Drawers */}
      <NewVendorBillModal open={newBillOpen} onClose={() => setNewBillOpen(false)} coaAccounts={coaOptions} defaultPayeePlaceholder={profileCfg.copy.moneyOutDefaultPayeePlaceholder} />
      <PayBillModal open={Boolean(payBillTarget)} onClose={() => setPayBillTarget(null)} bill={payBillTarget} />
      <PurchaseOrderModal open={Boolean(poModalMode)} onClose={() => setPoModalMode(null)} mode={poModalMode ?? "create"} defaultPoId={landedPo} />
      <VendorTaxProfileModal open={w9ModalOpen} onClose={() => setW9ModalOpen(false)} />
      <NachaAchModal open={nachaModalOpen} onClose={() => setNachaModalOpen(false)} />
      <CompanyTaxInfoModal
        open={companyTaxModalOpen}
        onClose={() => {
          setCompanyTaxModalOpen(false);
          void queryClient.invalidateQueries({ queryKey: ["finance-1099-iris-preview", activeTenant] });
        }}
      />
      <VoidCheckConfirmModal target={voidCheckTarget} onClose={() => setVoidCheckTarget(null)} />
    </>
  );
}
