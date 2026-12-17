import { chartAccount, paymentRoles } from "./components/PostingAccountSelect";
import { useRegisterAccounts } from "./components/useRegisterAccounts";
import { useEffect, useMemo, useRef, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import type { ColumnDef } from "@tanstack/react-table";
import {
  Check,
  Landmark,
  LogIn,
  Plus,
  Printer,
  Search,
  Trash2,
  Upload,
} from "lucide-react";
import { DataTable } from "../../components/DataTable";
import { DrawerModal } from "../../components/DrawerModal";
import { RowActionMenu } from "../../components/RowActionMenu";
import { bomcadApi } from "../../api/client";
import { useQueryErrorToast } from "../../api/useQueryErrorToast";
import { DEMO_BANK_LINES } from "../../data/demoWorkspace";
import {
  countOf,
  formatLocalTimestamp,
  formatMoney,
  formatShortDate,
  formatSignedMoney,
  normalizeZero,
  parseDecimal,
  todayIsoDate,
  triggerBlobDownload,
} from "../../lib/format";
import { usePageAddress } from "../../lib/usePageAddress";
import { bankingRecordPath } from "../../lib/routing";
import { consumeNavHint, useNavHintListener } from "../../lib/navHints";
import { inBrowserSample } from "../../lib/browserSample";
import { useOrchard } from "./sampleBooks";
import { CashPlanView } from "./CashPlanView";
import { getProfileConfig } from "../../lib/profiles";
import { useAppState, useCapabilities } from "../../state/AppStateContext";
import type { ImportStatementOptionsRequest, JournalEntryView } from "../../types/domain";
import {
  cleanCheckbookText,
  exportRowsToCsv,
  formatCheckbookRef,
  getHumanEntryDescription,
  printLedgerTable,
  type JournalEntryWithHumanDesc,
} from "./components/booksExportUtils";
import {
  findBankRecord,
  type BankRecordLink,
  writtenChecks,
  extractLiveBankLines,
  resolveRegisterPayeeAndMemo,
  type BankFeedLine,
  type CheckbookCheckRow,
  type RegisterEntryWithPayee,
} from "./components/checkbookRecords";
import {
  CheckbookRecordDepositModal,
  CheckbookTransferModal,
  CheckbookWriteCheckModal,
  PREVIEW_CHECKBOOK_ENTRIES,
  VoidCheckConfirmModal,
  type VoidConfirmTarget,
} from "./components/CheckbookActionModals";
import { CheckStatus, checkIssueLabel, useCheckPrinting } from "./components/CheckPrinting";
import { OpeningBalancesModal } from "./components/CompanyTaxInfoModal";
import { FeedReconciliation } from "./components/FeedReconciliation";
import { PaperReconcilePanel } from "./components/PaperReconcilePanel";
import { LoadErrorBanner } from "./components/LoadErrorBanner";
import { AccountSearchSelect, pickDefaultAccount } from "./components/SearchSelect";

interface CoaAccountOption {
  code: string;
  name: string;
  role: string;
  accountType: string;
  balance: string;
  active: boolean;
}

interface UndepositedReceiptItem {
  journal_entry_id: string;
  posting_date: string;
  reference: string;
  memo: string;
  undeposited_account: string;
  amount: string;
}

interface SplitDraftRow {
  id: string;
  account_code: string;
  amount: string;
  memo: string;
}

interface PayeeRuleView {
  rule_id: string;
  pattern: string;
  match_kind: string;
  target_account: string;
  account_code_filter?: string;
  memo_template?: string;
  priority: number;
  active: boolean;
}

function extractPayeeRules(raw: unknown): PayeeRuleView[] {
  const list = Array.isArray(raw)
    ? raw
    : raw && typeof raw === "object" && Array.isArray((raw as Record<string, unknown>).rules)
      ? ((raw as Record<string, unknown>).rules as unknown[])
      : [];
  return (list as Array<Record<string, unknown>>)
    .filter((r) => typeof r?.rule_id === "string")
    .map((r) => ({
      rule_id: String(r.rule_id),
      pattern: String(r.pattern ?? ""),
      match_kind: String(r.match_kind ?? "contains"),
      target_account: String(r.target_account ?? ""),
      account_code_filter:
        typeof r.account_code_filter === "string" ? r.account_code_filter : undefined,
      memo_template: typeof r.memo_template === "string" ? r.memo_template : undefined,
      priority: Number(r.priority ?? 0),
      active: r.active !== false,
    }));
}

const PREVIEW_BANK_ACCOUNTS: CoaAccountOption[] = [
  { code: "1100", name: "Operating Checking", role: "bank", accountType: "Asset", balance: "148250.00", active: true },
  { code: "1110", name: "Reserve / Savings", role: "bank", accountType: "Asset", balance: "62000.00", active: true },
  { code: "1120", name: "Undeposited Funds", role: "undeposited_funds", accountType: "Asset", balance: "6420.00", active: true },
  { code: "2050", name: "Business Credit Card", role: "credit_card", accountType: "Liability", balance: "1626.68", active: true },
  { code: "2310", name: "Operating Line of Credit (LOC)", role: "operating_loc", accountType: "Liability", balance: "0.00", active: true },
  { code: "2510", name: "Revolving Line of Credit (LOC)", role: "operating_loc", accountType: "Liability", balance: "0.00", active: true },
];

const REGISTER_ROLES = new Set([...paymentRoles, "undeposited_funds", "processor_clearing"]);

function detectStatementFormat(filename: string, rawContent: string): "ofx" | "csv" | "json_lines" {
  const lower = filename.trim().toLowerCase();
  if (lower.endsWith(".ofx") || lower.endsWith(".qfx") || lower.endsWith(".qbo")) {
    return "ofx";
  }
  if (lower.endsWith(".jsonl") || lower.endsWith(".json")) {
    return "json_lines";
  }
  const head = rawContent.slice(0, 512).toUpperCase();
  if (head.includes("<OFX>") || head.includes("OFXHEADER:") || head.includes("<STMTTRN>")) {
    return "ofx";
  }
  return "csv";
}

function extractUndepositedReceipts(raw: unknown): UndepositedReceiptItem[] {
  const list = Array.isArray(raw)
    ? raw
    : raw && typeof raw === "object" && Array.isArray((raw as Record<string, unknown>).receipts)
      ? ((raw as Record<string, unknown>).receipts as unknown[])
      : [];
  return (list as Array<Record<string, unknown>>)
    .filter((r) => r && typeof r.journal_entry_id === "string")
    .map((r) => ({
      journal_entry_id: String(r.journal_entry_id),
      posting_date: String(r.posting_date ?? ""),
      reference: String(r.reference ?? ""),
      memo: String(r.memo ?? ""),
      undeposited_account: String(r.undeposited_account ?? "1120"),
      amount: String(r.amount ?? "0.00"),
    }));
}

function findSampleBankRecord(
  link: BankRecordLink,
  accounts: CoaAccountOption[],
  register: JournalEntryView[],
  statement: BankFeedLine[],
) {
  const codes = accounts.map(account => account.code).filter(code => !link.account || code === link.account);
  if (link.kind === "feed") {
    const lines = statement.filter(line => line.id === link.id && codes.includes(line.account));
    if (lines.length > 1) return { kind: "choose" as const, accounts: lines.map(line => line.account) };
    const [line] = lines;
    return line ? { kind: "feed" as const, account: line.account, line } : null;
  }

  const entry = register.find(record => record.id === link.id);
  if (!entry) return null;
  const matches = codes.filter(code => entry.lines.some(posting => posting.account === code));
  if (matches.length > 1) return { kind: "choose" as const, accounts: matches };
  const [account] = matches;
  return account ? { kind: "register" as const, account, entry } : null;
}

export function BankingReconView() {
  const {
    activeTenant,
    activeCompany,
    activeTenantProfile,
    isLiveServerConnected,
    liveAuthenticated,
    authUser,
    setAuthModalOpen,
    navigate,
    inspect,
    inspected,
    inspectorOpen,
    clearInspected,
    pushToast,
    reportApiError,
  } = useAppState();
  const caps = useCapabilities();
  const queryClient = useQueryClient();
  const booksDefaults = getProfileConfig(activeTenantProfile).books;
  const orchard = useOrchard();
  const sample = orchard.books;

  const [activeTab, setActiveTab] = useState<"register" | "paper" | "feed" | "checks" | "cash">("register");
  const [previewLines, setPreviewLines] = useState<BankFeedLine[]>(() =>
    DEMO_BANK_LINES.map((l) => ({ ...l, suggestedMatches: [] })),
  );
  const [previewRegisterByAcct, setPreviewRegisterByAcct] = useState<
    Record<string, JournalEntryView[]>
  >(() => PREVIEW_CHECKBOOK_ENTRIES);
  const [selectedAccount, setSelectedAccount] = useState<string>("1100");
  const [request, setRequest] = useState<BankRecordLink | null>(null);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [selectedRegisterId, setSelectedRegisterId] = useState<string | null>(null);
  const matchLookup = useRef<AbortController | null>(null);
  useEffect(() => () => matchLookup.current?.abort(), [activeTenant, activeCompany, selectedAccount, selectedId, activeTab, inspectorOpen]);
  const [submitting, setSubmitting] = useState(false);

  // Checkbook Register filters, pagination, quick-entry & action drawers
  const [regFilterChip, setRegFilterChip] = useState<
    "all" | "uncleared" | "splits" | "payments" | "deposits"
  >("all");
  const [showQuickEntry, setShowQuickEntry] = useState(
    () => !inBrowserSample && (typeof window === "undefined" || !window.matchMedia?.("(max-width: 640px)").matches),
  );
  const [showDateFilter, setShowDateFilter] = useState(false);
  const [regSearch, setRegSearch] = useState("");
  const [regFrom, setRegFrom] = useState("");
  const [regTo, setRegTo] = useState("");
  const [regIncludeReversed, setRegIncludeReversed] = useState(false);
  const [extraRegisterEntries, setExtraRegisterEntries] = useState<JournalEntryWithHumanDesc[]>([]);
  const [loadingMoreReg, setLoadingMoreReg] = useState(false);
  const [voidingEntryId, setVoidingEntryId] = useState<string | null>(null);
  const [voidConfirmTarget, setVoidConfirmTarget] = useState<VoidConfirmTarget | null>(null);
  const [writeCheckOpen, setWriteCheckOpen] = useState(false);
  const [recordDepositOpen, setRecordDepositOpen] = useState(false);
  const [transferOpen, setTransferOpen] = useState(false);
  const [openingBalOpen, setOpeningBalOpen] = useState(false);

  // Check stock, printer calibration & batch print state
  const [batchCheckStock, setBatchCheckStock] = useState<"preprinted" | "blank">("preprinted");
  const [checkOffsetX, setCheckOffsetX] = useState<string>(() => {
    try {
      return localStorage.getItem("bomcad.checkOffsetX") || "0";
    } catch {
      return "0";
    }
  });
  const [checkOffsetY, setCheckOffsetY] = useState<string>(() => {
    try {
      return localStorage.getItem("bomcad.checkOffsetY") || "0";
    } catch {
      return "0";
    }
  });
  const [selection, setSelectedCheckIds] = useState<string[]>([]);
  const [printingAlignmentTest, setPrintingAlignmentTest] = useState(false);

  const parsedCheckOffsetX = useMemo(() => {
    const n = Number(checkOffsetX);
    return Number.isFinite(n) ? n : 0;
  }, [checkOffsetX]);
  const parsedCheckOffsetY = useMemo(() => {
    const n = Number(checkOffsetY);
    return Number.isFinite(n) ? n : 0;
  }, [checkOffsetY]);
  const printing = useCheckPrinting(batchCheckStock, parsedCheckOffsetX, parsedCheckOffsetY);

  const leaveRecord = () => {
    setRequest(null);
    setSelectedId(null);
    setSelectedRegisterId(null);
    if (inspected?.kind === "Checkbook Register Entry" || inspected?.kind === "Bank Statement Line") {
      clearInspected();
    }
  };

  useNavHintListener(() => {
    const action = consumeNavHint("bomcad.books.bankingAction");
    if (!action) return;
    leaveRecord();
    const account = consumeNavHint("bomcad.books.bankAccount") ?? undefined;
    const id = consumeNavHint("bomcad.books.bankRecord");
    if (account) setSelectedAccount(account);
    if (action === "register" || action === "feed") {
      setActiveTab(action);
      if (id) setRequest({ kind: action, account, id });
    } else if (action === "cash") {
      setActiveTab("cash");
    } else if (action === "write-check") {
      setActiveTab("register");
      setWriteCheckOpen(true);
    } else if (action === "deposit") {
      setActiveTab("register");
      setRecordDepositOpen(true);
    } else if (action === "reconcile") {
      setActiveTab("paper");
    }
  });

  // Inline Keyboard Quick-Entry Row state (Date -> Check# -> Payee -> Category -> Enterprise -> Amount -> Enter)
  const [qeDate, setQeDate] = useState(todayIsoDate);
  const [qeRef, setQeRef] = useState("");
  const [qeMethod, setQeMethod] = useState<"handwritten" | "queued" | "reference">("handwritten");
  const [qePayee, setQePayee] = useState("");
  const [qeCategory, setQeCategory] = useState("");
  const [qeEnterprise, setQeEnterprise] = useState("");
  const [qePayment, setQePayment] = useState("");
  const [qeDeposit, setQeDeposit] = useState("");
  const [qePosting, setQePosting] = useState(false);

  // Live Match modal state
  const [matchModalLine, setMatchModalLine] = useState<BankFeedLine | null>(null);
  const [matchJournalId, setMatchJournalId] = useState("");

  // Live Split modal state
  const [splitModalLine, setSplitModalLine] = useState<BankFeedLine | null>(null);
  const [splitMemo, setSplitMemo] = useState("");
  const [splitRows, setSplitRows] = useState<SplitDraftRow[]>([]);

  // Live Undeposited Funds (1120) batch modal state
  const [batchModalLine, setBatchModalLine] = useState<BankFeedLine | null>(null);
  const [selectedReceiptIds, setSelectedReceiptIds] = useState<string[]>([]);

  // Create & Match (Categorize) drawer state
  const [createMatchLine, setCreateMatchLine] = useState<BankFeedLine | null>(null);
  const [createMatchCategory, setCreateMatchCategory] = useState("");
  const [createMatchMemo, setCreateMatchMemo] = useState("");
  const [saveAsPayeeRule, setSaveAsPayeeRule] = useState(false);

  // Payee Auto-Rules drawer state
  const [rulesDrawerOpen, setRulesDrawerOpen] = useState(false);
  const [rulePattern, setRulePattern] = useState("");
  const [ruleMatchKind, setRuleMatchKind] = useState<"contains" | "regex">("contains");
  const [ruleTargetAcct, setRuleTargetAcct] = useState(booksDefaults.expenseAccounts[0] ?? "");
  const [ruleMemoTemplate, setRuleMemoTemplate] = useState("");

  const [reconcileDrawerOpen, setReconcileDrawerOpen] = useState(false);
  const [syncingPlaid, setSyncingPlaid] = useState(false);

  const accountsQuery = useRegisterAccounts();
  const allCoaAccounts = useMemo(() =>
    (sample?.accounts ?? accountsQuery.data ?? []).map(chartAccount).filter(a => a.active),
  [accountsQuery.data, sample?.accounts]);

  const defaultExpenseCode = useMemo(
    () => pickDefaultAccount(booksDefaults.expenseAccounts, allCoaAccounts, "6"),
    [allCoaAccounts, booksDefaults.expenseAccounts],
  );

  const defaultRevenueCode = useMemo(
    () => pickDefaultAccount(booksDefaults.revenueAccounts, allCoaAccounts, "4"),
    [allCoaAccounts, booksDefaults.revenueAccounts],
  );

  useEffect(() => {
    if (qeCategory && allCoaAccounts.length > 0 && !allCoaAccounts.some((a) => a.code === qeCategory)) {
      setQeCategory("");
    }
  }, [allCoaAccounts, qeCategory]);

  const reconcilableAccounts = useMemo<CoaAccountOption[]>(() => {
    if (inBrowserSample) return allCoaAccounts.filter(a => a.role === "bank");
    if (!isLiveServerConnected) return PREVIEW_BANK_ACCOUNTS;
    return allCoaAccounts.filter(a => REGISTER_ROLES.has(a.role)).sort((a, b) => a.code.localeCompare(b.code));
  }, [allCoaAccounts, isLiveServerConnected]);

  const activeAccountCode = isLiveServerConnected && !reconcilableAccounts.some(a => a.code === selectedAccount)
    ? reconcilableAccounts[0]?.code ?? ""
    : selectedAccount;

  const registerAccountCode = activeAccountCode === "ALL" ? "1100" : activeAccountCode;

  useEffect(() => {
    setExtraRegisterEntries([]);
  }, [activeTenant, activeTab, registerAccountCode, regFrom, regTo, regSearch, regIncludeReversed]);

  const registerQuery = useQuery({
    queryKey: [
      "finance-journal",
      activeTenant,
      activeCompany,
      registerAccountCode,
      regFrom,
      regTo,
      regSearch,
      regIncludeReversed,
    ],
    queryFn: () =>
      bomcadApi.getFinanceJournal(activeTenant, {
        company: activeCompany,
        account: registerAccountCode,
        ...(regFrom ? { from: regFrom } : {}),
        ...(regTo ? { to: regTo } : {}),
        ...(regSearch.trim() ? { q: regSearch.trim() } : {}),
        include_reversed: regIncludeReversed,
        order: "desc",
        limit: 200,
      }),
    enabled: liveAuthenticated && Boolean(registerAccountCode),
    retry: false,
  });

  const checksLookupQuery = useQuery(writtenChecks(
    activeTenant, activeCompany, liveAuthenticated && (activeTab === "register" || activeTab === "checks"),
  ));

  const allChecks = useMemo<CheckbookCheckRow[]>(() => {
    if (sample) return [];
    if (liveAuthenticated) {
      return checksLookupQuery.data ?? [];
    }
    const entries = previewRegisterByAcct[registerAccountCode] ?? [];
    return entries
      .filter((e) => parseDecimal(e.account_delta ?? "0") < 0)
      .map((e, idx) => ({
        check_id: `CHK-PREV-${idx + 1}`,
        check_number: e.reference || `10${idx + 1}`,
        date: e.date,
        payee_name: getHumanEntryDescription(e),
        bank_account_code: registerAccountCode,
        amount: Math.abs(parseDecimal(e.account_delta ?? "0")).toFixed(2),
        memo: e.lines[0]?.memo ?? "",
        status: e.is_reversed ? "voided" : "issued",
        journal_entry_id: e.id,
        queued: false,
        cleared: Boolean(e.cleared_on),
        voided: Boolean(e.is_reversed),
      }));
  }, [liveAuthenticated, checksLookupQuery.data, previewRegisterByAcct, registerAccountCode, sample]);

  const checkByJournalId = useMemo(() => {
    const map = new Map<string, CheckbookCheckRow>();
    for (const item of allChecks) {
      if (item.journal_entry_id) map.set(item.journal_entry_id, item);
    }
    return map;
  }, [allChecks]);

  const liveCheckPayeeByJournalId = useMemo(() => {
    const map = new Map<string, string>();
    if (!liveAuthenticated && !sample) return map;
    for (const item of sample?.checks ?? allChecks) {
      const payee = item.payee_name?.trim();
      if (item.journal_entry_id && payee) {
        map.set(item.journal_entry_id, payee);
      }
    }
    return map;
  }, [allChecks, liveAuthenticated, sample?.checks]);

  useQueryErrorToast(
    "the checkbook register",
    registerQuery.error,
    liveAuthenticated && activeTab === "register",
  );

  const statementsQuery = useQuery({
    queryKey: ["books-statements", activeTenant, activeCompany, activeAccountCode],
    queryFn: () =>
      bomcadApi.booksOp<unknown>(activeTenant, "books.statements.list", {
        company: activeCompany,
        account_code: activeAccountCode,
      }),
    enabled: liveAuthenticated && Boolean(activeAccountCode) && activeAccountCode !== "ALL",
    retry: false,
  });

  const undepositedQuery = useQuery({
    queryKey: ["books-undeposited", activeTenant],
    queryFn: () => bomcadApi.booksOp<unknown>(activeTenant, "books.statements.undeposited_list", {}),
    enabled: liveAuthenticated,
    retry: false,
  });

  const payeeRulesQuery = useQuery({
    queryKey: ["books-payee-rules", activeTenant],
    queryFn: () => bomcadApi.booksOp<unknown>(activeTenant, "books.statements.rules.list", {}),
    enabled: liveAuthenticated,
    retry: false,
  });

  const suggestQuery = useQuery({
    queryKey: ["books-statement-suggest", activeTenant, activeCompany, activeAccountCode],
    queryFn: () =>
      bomcadApi.booksOp<unknown>(activeTenant, "books.statements.suggest", {
        company: activeCompany,
        account_code: activeAccountCode,
      }),
    enabled: liveAuthenticated && Boolean(activeAccountCode) && activeAccountCode !== "ALL",
    retry: false,
  });

  const integrationsStatusQuery = useQuery({
    queryKey: ["integrations-status", activeTenant],
    queryFn: () => bomcadApi.getIntegrationsStatus(activeTenant),
    enabled: liveAuthenticated,
    retry: false,
  });

  const credentialsQuery = useQuery({
    queryKey: ["integrations-credentials", activeTenant],
    queryFn: () => bomcadApi.listIntegrationCredentials(activeTenant),
    enabled: liveAuthenticated,
    retry: false,
  });

  useQueryErrorToast("the bank feed", statementsQuery.error, liveAuthenticated);

  const plaidConfigured = useMemo(() => {
    const fromCreds = credentialsQuery.data?.credentials?.some(
      (c) => c.provider.toLowerCase() === "plaid" && c.configured,
    );
    const fromAdapters = integrationsStatusQuery.data?.adapters?.some(
      (a) =>
        (a.id?.toLowerCase() === "plaid" || a.provider?.toLowerCase() === "plaid") &&
        Boolean(a.configured),
    );
    return Boolean(fromCreds || fromAdapters);
  }, [credentialsQuery.data, integrationsStatusQuery.data]);

  const payeeRules = useMemo(
    () => extractPayeeRules(payeeRulesQuery.data),
    [payeeRulesQuery.data],
  );

  const suggestedCategoryByLineId = useMemo(() => {
    const raw = suggestQuery.data;
    const list = Array.isArray(raw)
      ? raw
      : raw && typeof raw === "object" && Array.isArray((raw as Record<string, unknown>).suggestions)
        ? ((raw as Record<string, unknown>).suggestions as unknown[])
        : [];
    const map = new Map<string, { account: string; memo?: string }>();
    for (const item of list as Array<Record<string, unknown>>) {
      if (typeof item?.line_id === "string" && typeof item?.suggested_account === "string") {
        map.set(item.line_id, {
          account: item.suggested_account,
          memo: typeof item.suggested_memo === "string" ? item.suggested_memo : undefined,
        });
      }
    }
    return map;
  }, [suggestQuery.data]);

  const undepositedReceipts = useMemo<UndepositedReceiptItem[]>(
    () => extractUndepositedReceipts(undepositedQuery.data),
    [undepositedQuery.data],
  );

  const sampleLines = useMemo(
    () => extractLiveBankLines(sample?.bankFeed, activeAccountCode) ?? [],
    [sample?.bankFeed, activeAccountCode],
  );
  const lines = useMemo<BankFeedLine[]>(() => {
    if (inBrowserSample) return sampleLines.filter(line => line.account === activeAccountCode);
    if (isLiveServerConnected) {
      const live = extractLiveBankLines(statementsQuery.data, activeAccountCode);
      return live ?? [];
    }
    if (selectedAccount === "ALL") {
      return previewLines;
    }
    return previewLines.filter((l) => l.account.startsWith(selectedAccount));
  }, [sampleLines, isLiveServerConnected, statementsQuery.data, activeAccountCode, selectedAccount, previewLines]);

  const selectedAccountMeta = reconcilableAccounts.find((a) => a.code === activeAccountCode);
  const registerAccountMeta =
    reconcilableAccounts.find((a) => a.code === registerAccountCode) ??
    allCoaAccounts.find((a) => a.code === registerAccountCode);
  const registerAcctType = registerAccountMeta?.accountType.toLowerCase() ?? "";
  const isLiabilityRegister = Boolean(
    registerAccountCode.startsWith("2") ||
      registerAccountCode === "2050" ||
      registerAccountCode === "2310" ||
      registerAccountCode === "2500" ||
      registerAccountCode === "2510" ||
      registerAcctType.includes("liability") ||
      registerAcctType === "credit_card" ||
      registerAcctType.includes("credit card") ||
      registerAccountMeta?.role === "credit_card" ||
      registerAccountMeta?.role === "operating_loc" ||
      registerAccountMeta?.role === "loc" ||
      registerAccountMeta?.role === "line_of_credit",
  );

  const registerModel = useMemo(() => {
    if (liveAuthenticated) {
      const reg = registerQuery.data;
      const firstPage = (reg?.entries ?? []) as JournalEntryWithHumanDesc[];
      const seen = new Set(firstPage.map((e) => e.id));
      const entries = [
        ...firstPage,
        ...extraRegisterEntries.filter((e) => !seen.has(e.id)),
      ];
      const total = reg?.total ?? entries.length;
      const opening =
        reg?.opening_balance !== undefined && reg?.opening_balance !== null && String(reg.opening_balance).trim() !== ""
          ? String(reg.opening_balance)
          : "0.00";
      const closing =
        reg?.closing_balance ??
        registerAccountMeta?.balance ??
        (entries[0]?.running_balance ?? "0.00");
      return { entries, total, opening, closing };
    }

    const baseList: RegisterEntryWithPayee[] = sample?.register ?? previewRegisterByAcct[registerAccountCode] ?? [];
    const needle = regSearch.trim().toLowerCase();
    const filtered = baseList.filter((e) => {
      if (!regIncludeReversed && (e.is_reversed || Boolean(e.reverses_entry_id))) return false;
      if (regFrom && e.date < regFrom) return false;
      if (regTo && e.date > regTo) return false;
      if (needle) {
        const hay = [
          e.id,
          e.reference,
          e.payee_name,
          getHumanEntryDescription(e),
          ...e.lines.map((l) => `${l.account} ${l.account_name} ${l.memo}`),
        ]
          .join(" ")
          .toLowerCase();
        if (!hay.includes(needle)) return false;
      }
      return true;
    });
    const newestBal =
      baseList[0]?.running_balance ?? registerAccountMeta?.balance ?? "0.00";
    const oldest = filtered[filtered.length - 1];
    const openingCalc = oldest
      ? (
          parseDecimal(oldest.running_balance ?? "0") - parseDecimal(oldest.account_delta ?? "0")
        ).toFixed(2)
      : newestBal;
    return {
      entries: filtered as JournalEntryWithHumanDesc[],
      total: filtered.length,
      opening: openingCalc,
      closing: filtered[0]?.running_balance ?? newestBal,
    };
  }, [
    liveAuthenticated,
    registerQuery.data,
    extraRegisterEntries,
    registerAccountMeta,
    previewRegisterByAcct,
    sample?.register,
    registerAccountCode,
    regFrom,
    regTo,
    regSearch,
    regIncludeReversed,
  ]);

  const handlePreviewRegisterPosted = (accountCode: string, entry: JournalEntryView) => {
    if (sample) {
      orchard.post(entry);
      setRegFilterChip("all");
      setRegSearch(""); setRegFrom(""); setRegTo("");
      setSelectedRegisterId(entry.id);
      return;
    }
    setPreviewRegisterByAcct((prev) => {
      const existing = prev[accountCode] ?? [];
      const prevBal = parseDecimal(
        existing[0]?.running_balance ??
          reconcilableAccounts.find((a) => a.code === accountCode)?.balance ??
          "0",
      );
      const nextBal = prevBal + parseDecimal(entry.account_delta ?? "0");
      const hydrated: JournalEntryView = {
        ...entry,
        running_balance: nextBal.toFixed(2),
      };
      return {
        ...prev,
        [accountCode]: [hydrated, ...existing],
      };
    });
  };

  const inspectRegisterEntry = (entry: RegisterEntryWithPayee) => {
    setSelectedRegisterId(entry.id);
    const delta = parseDecimal(entry.account_delta ?? "0");
    const check = checkByJournalId.get(entry.id);
    const status = entry.is_reversed
      ? { label: "Reversed", tone: "orange" as const }
      : entry.reverses_entry_id
        ? { label: "Reversal Entry", tone: "amber" as const }
        : { label: entry.cleared_on || check?.cleared ? "Cleared" : "Posted", tone: "green" as const };
    const offsetLines = entry.lines.filter(
      (l) => l.account.toLowerCase() !== registerAccountCode.toLowerCase(),
    );
    const { payee: rowPayee, memo: rowMemo } = resolveRegisterPayeeAndMemo(
      entry,
      offsetLines,
      liveCheckPayeeByJournalId.get(entry.id),
    );
    const ref = formatCheckbookRef(entry.reference);
    inspect({
      id: entry.id,
      kind: "Checkbook Register Entry",
      area: "books",
      title: rowPayee || entry.reference || entry.id,
      subtitle: rowMemo || (ref === "—" ? undefined : ref),
      status,
      deepLink: `bomcad://${activeTenant}/${bankingRecordPath("register", entry.id, registerAccountCode)}`,
      sections: [
        ...(offsetLines.length > 1 && !entry.is_reversed && !entry.reverses_entry_id ? [{
          title: delta < 0 ? "Payment split" : "Deposit split",
          items: offsetLines.map((line) => ({
            label: line.account_name || line.account,
            value: formatMoney((parseDecimal(line.credit) - parseDecimal(line.debit)) * (delta < 0 ? -1 : 1)),
          })),
        }] : []),
        {
          title: "Transaction Summary",
          items: [
            ...(check && checkIssueLabel(check) ? [{ label: "Check", value: checkIssueLabel(check) }] : []),
            ...(check?.printed_at ? [{ label: "Print confirmed", value: formatLocalTimestamp(check.printed_at) }] : []),
            ...(check?.void_date ? [{ label: "Voided", value: [formatShortDate(check.void_date, true), check.void_reason].filter(Boolean).join(" · ") }] : []),
            { label: "Date", value: entry.date, mono: true },
            ...(entry.cleared_on ? [{ label: "Cleared by", value: formatShortDate(entry.cleared_on, true) }] : []),
            ...(ref !== "—" ? [{ label: "Reference", value: ref, mono: true }] : []),
            { label: "Account", value: `${registerAccountCode}${registerAccountMeta ? ` — ${registerAccountMeta.name}` : ""}` },
            {
              label: "Account Change",
              value: formatMoney(delta, "USD", true),
              mono: true,
              tone: isLiabilityRegister
                ? delta <= 0
                  ? "green"
                  : "red"
                : delta >= 0
                  ? "green"
                  : "red",
            },
            {
              label: "Running Balance",
              value: entry.running_balance !== undefined ? formatMoney(entry.running_balance) : "—",
              mono: true,
            },
            ...(entry.reversed_by_id
              ? [{ label: "Reversed By", value: entry.reversed_by_id, mono: true, tone: "orange" as const }]
              : []),
            ...(entry.reverses_entry_id
              ? [{ label: "Reverses Entry", value: entry.reverses_entry_id, mono: true, tone: "amber" as const }]
              : []),
          ],
        },
        {
          title: `Journal Lines (${entry.lines.length})`,
          items: entry.lines.map((l) => {
            const dr = parseDecimal(l.debit);
            const cr = parseDecimal(l.credit);
            const memo = l.memo ? cleanCheckbookText(l.memo) : "";
            const amtLabel = dr > 0 ? `Dr ${formatMoney(dr)}` : `Cr ${formatMoney(cr)}`;
            return {
              label: `${l.account} ${l.account_name}`,
              value: memo ? `${amtLabel} · ${memo}` : amtLabel,
              mono: true,
            };
          }),
        },
      ],
    });
  };

  async function openMatchedEntry(line: BankFeedLine, journalId: string) {
    if (sample) {
      const match = findSampleBankRecord(
        { kind: "register", account: line.account, id: journalId },
        reconcilableAccounts,
        sample.register,
        sampleLines,
      );
      if (match?.kind !== "register") {
        pushToast({ tone: "warn", title: "The matched entry couldn’t be found in this account." });
        return;
      }
      navigate(bankingRecordPath("register", match.entry.id, match.account));
      return;
    }

    matchLookup.current?.abort();
    const lookup = new AbortController();
    matchLookup.current = lookup;
    const { account } = line;
    try {
      const register = await findBankRecord(activeTenant, activeCompany,
        { kind: "register", account, id: journalId }, [account], lookup.signal);
      if (lookup.signal.aborted) return;
      const bankRecord = await findBankRecord(activeTenant, activeCompany,
        { kind: "feed", account, id: line.id }, [account], lookup.signal);
      if (lookup.signal.aborted) return;
      if (bankRecord?.kind !== "feed" || bankRecord.line.matchedJournalId !== journalId) {
        void queryClient.invalidateQueries({ queryKey: ["books-statements", activeTenant, activeCompany, account] });
        if (bankRecord?.kind === "feed") {
          inspectFeedLine(bankRecord.line);
          pushToast({ tone: "warn", title: bankRecord.line.matchedJournalId
            ? "This match has changed. Check the updated entry."
            : "This bank transaction is no longer matched." });
        } else {
          clearInspected();
          setSelectedId(null);
          pushToast({ tone: "warn", title: "This bank transaction couldn’t be found in this account." });
        }
        return;
      }
      if (register?.kind !== "register") {
        pushToast({ tone: "warn", title: "The matched entry couldn’t be found in this account." });
        return;
      }
      navigate(bankingRecordPath("register", register.entry.id, account));
    } catch (error) {
      if (!lookup.signal.aborted) reportApiError("Open matched entry", error);
    } finally {
      if (matchLookup.current === lookup) matchLookup.current = null;
    }
  }

  const inspectFeedLine = (line: BankFeedLine) => {
    const { matchedJournalId } = line;
    setSelectedId(line.id);
    inspect({
      id: line.id,
      kind: "Bank Statement Line",
      area: "books",
      title: line.payee,
      status: {
        label: line.status,
        tone: line.status === "Matched" || line.status === "Split" ? "green" : "orange",
      },
      deepLink: `bomcad://${activeTenant}/${bankingRecordPath("feed", line.id, line.account)}`,
      sections: [
        {
          title: "Feed Transaction",
          items: [
            { label: "Posted Date", value: line.date, mono: true },
            { label: "Account", value: line.account, mono: true },
            { label: "Amount", value: formatMoney(line.amount), mono: true },
            { label: "Memo", value: line.memo || "—" },
            ...(matchedJournalId ? [{ label: "Matched Journal", value: matchedJournalId, mono: true }] : []),
            ...(line.suggestedRule ? [{ label: "Suggestion", value: line.suggestedRule }] : []),
          ],
          ...((liveAuthenticated || sample) && matchedJournalId && { actions: [{
            label: "Open matched entry",
            onClick: () => void openMatchedEntry(line, matchedJournalId),
          }] }),
        },
      ],
    });
  };

  const accountCodes = reconcilableAccounts.map(a => a.code);
  const linked = useQuery({
    queryKey: ["finance-journal", activeTenant, "bank-record", activeCompany, request, accountCodes],
    queryFn: ({ signal }) => findBankRecord(activeTenant, activeCompany, request!, accountCodes, signal),
    enabled: liveAuthenticated && Boolean(request) && accountsQuery.isSuccess,
    retry: false,
  });
  const sampleMatch = useMemo(
    () => sample && request
      ? findSampleBankRecord(request, reconcilableAccounts, sample.register, sampleLines)
      : undefined,
    [sample, reconcilableAccounts, sampleLines, request],
  );
  const match = sample ? sampleMatch : linked.data;
  useEffect(() => {
    if (!request || (!liveAuthenticated && !sample) || linked.isFetching) return;
    if (accountsQuery.isError || linked.isError || match === null) {
      pushToast({
        tone: "warn",
        title: match === null ? "Transaction not found in this account" : "Couldn’t open the linked transaction",
      });
      setRequest(null);
      return;
    }
    if (!match || match.kind === "choose") return;
    if (match.account !== registerAccountCode) {
      setSelectedAccount(match.account);
      return;
    }
    if (match.kind === "register") {
      if (checksLookupQuery.isLoading) return;
      const { entry } = match;
      setRegFilterChip("all");
      setRegSearch("");
      setRegFrom(entry.date);
      setRegTo(entry.date);
      setRegIncludeReversed(entry.is_reversed || Boolean(entry.reverses_entry_id));
      inspectRegisterEntry(entry);
    } else {
      inspectFeedLine(match.line);
    }
    setRequest(null);
  }, [request, sample, liveAuthenticated, accountsQuery.isError, linked.isFetching, linked.isError, match,
    registerAccountCode, checksLookupQuery.isLoading]);

  const viewing = inspectorOpen && (activeTab === "register" && inspected?.kind === "Checkbook Register Entry"
    ? selectedRegisterId : activeTab === "feed" && inspected?.kind === "Bank Statement Line" ? selectedId : null);
  const bankPage = activeTab === "feed" ? "feed" : "register";
  usePageAddress(activeTenant, !liveAuthenticated && !sample || request || !registerAccountCode ? undefined
    : activeTab === "cash" ? sample ? "#books/banking?tab=cash" : "#books/banking?tab=cash&account=" + encodeURIComponent(registerAccountCode)
    : viewing ? "#" + bankingRecordPath(bankPage, viewing, registerAccountCode)
    : sample && activeTab === "register" ? "#books/banking"
    : activeTab === "register" || activeTab === "feed"
      ? `#books/banking?tab=${bankPage}&account=${encodeURIComponent(registerAccountCode)}`
      : "#books/banking");

  const invalidateBankingQueries = async () => {
    setExtraRegisterEntries([]);
    await queryClient.invalidateQueries({ queryKey: ["finance-journal", activeTenant] });
    await queryClient.invalidateQueries({ queryKey: ["books-checks", activeTenant] });
    await queryClient.invalidateQueries({ queryKey: ["books-statements", activeTenant] });
    await queryClient.invalidateQueries({ queryKey: ["books-undeposited", activeTenant] });
    await queryClient.invalidateQueries({ queryKey: ["books-payee-rules", activeTenant] });
    await queryClient.invalidateQueries({ queryKey: ["books-statement-suggest", activeTenant] });
    await queryClient.invalidateQueries({ queryKey: ["books-reconcile-status", activeTenant] });
    await queryClient.invalidateQueries({ queryKey: ["paper-reconcile-status", activeTenant] });
    await queryClient.invalidateQueries({ queryKey: ["paper-reconcile-history", activeTenant] });
    await queryClient.invalidateQueries({ queryKey: ["books-accounts", activeTenant] });
    await queryClient.invalidateQueries({ queryKey: ["statements", activeTenant] });
    await queryClient.invalidateQueries({ queryKey: ["overview", activeTenant] });
  };

  const handleLoadMoreRegister = async () => {
    if (!liveAuthenticated || loadingMoreReg) return;
    setLoadingMoreReg(true);
    try {
      const res = await bomcadApi.getFinanceJournal(activeTenant, {
        company: activeCompany,
        account: registerAccountCode,
        ...(regFrom ? { from: regFrom } : {}),
        ...(regTo ? { to: regTo } : {}),
        ...(regSearch.trim() ? { q: regSearch.trim() } : {}),
        include_reversed: regIncludeReversed,
        order: "desc",
        limit: 200,
        offset: registerModel.entries.length,
      });
      setExtraRegisterEntries((prev) => [
        ...prev,
        ...((res.entries ?? []) as JournalEntryWithHumanDesc[]),
      ]);
    } catch (err) {
      reportApiError("Load more checkbook entries", err);
    } finally {
      setLoadingMoreReg(false);
    }
  };

  const handleAlignmentTestPrint = async () => {
    if (!isLiveServerConnected) {
      pushToast({
        tone: "info",
        title: `Preview alignment test (X ${parsedCheckOffsetX}mm, Y ${parsedCheckOffsetY}mm)`,
        detail: "Connect to your workspace to download the alignment test PDF.",
      });
      return;
    }
    setPrintingAlignmentTest(true);
    try {
      const pdfRes = await bomcadApi.downloadCheckAlignmentTestPdf(activeTenant, {
        company: activeCompany,
        preprinted_stock: batchCheckStock === "preprinted",
        offset_x_mm: parsedCheckOffsetX,
        offset_y_mm: parsedCheckOffsetY,
      });
      triggerBlobDownload(pdfRes.blob, pdfRes.filename || `check-alignment-test-${batchCheckStock}.pdf`);
      pushToast({
        tone: "ok",
        title: "Downloaded alignment test PDF",
        detail: `Offsets applied: X ${parsedCheckOffsetX} mm, Y ${parsedCheckOffsetY} mm.`,
      });
    } catch (err) {
      reportApiError("Print alignment test check", err);
    } finally {
      setPrintingAlignmentTest(false);
    }
  };

  const handleVoidCheckById = async (
    check: CheckbookCheckRow,
    voidDate: string,
    reason: string,
  ): Promise<boolean> => {
    if (!isLiveServerConnected) {
      pushToast({ tone: "info", title: "Not saved", detail: "Bomcad isn't connected to your company." });
      return true;
    }
    setVoidingEntryId(check.check_id);
    try {
      await bomcadApi.booksOp(activeTenant, "books.checks.void", {
        company: activeCompany,
        check_id: check.check_id,
        void_date: voidDate,
        reason,
      });
      await invalidateBankingQueries();
      setSelectedCheckIds((prev) => prev.filter((id) => id !== check.check_id));
      pushToast({
        tone: "warn",
        title: `Voided Check #${check.check_number}`,
        detail: `Voided on ${formatShortDate(voidDate, true)}. The payment was reversed.`,
      });
      return true;
    } catch (err) {
      reportApiError(`Void check ${check.check_id}`, err);
      return false;
    } finally {
      setVoidingEntryId(null);
    }
  };

  const openVoidCheckConfirm = (check: CheckbookCheckRow) => {
    setVoidConfirmTarget({
      mode: "void_check",
      label: `Check #${check.check_number} — ${check.payee_name}`,
      entryDate: check.date,
      amount: check.amount,
      defaultReason: "Voided check",
      onConfirm: (voidDate, reason) => handleVoidCheckById(check, voidDate, reason),
    });
  };

  const handleVoidOrReverseEntry = async (
    entry: JournalEntryWithHumanDesc,
    reversalDate: string,
    reason: string,
  ): Promise<boolean> => {
    const matchedCheckId = checkByJournalId.get(entry.id)?.check_id;
    if (!isLiveServerConnected) {
      setPreviewRegisterByAcct((prev) => {
        const list = prev[registerAccountCode] ?? [];
        return {
          ...prev,
          [registerAccountCode]: list.map((row) =>
            row.id === entry.id ? { ...row, is_reversed: true } : row,
          ),
        };
      });
      pushToast({ tone: "info", title: "Not saved", detail: "Bomcad isn't connected to your company." });
      return true;
    }

    setVoidingEntryId(entry.id);
    try {
      if (matchedCheckId) {
        await bomcadApi.booksOp(activeTenant, "books.checks.void", {
          company: activeCompany,
          check_id: matchedCheckId,
          void_date: reversalDate,
          reason,
        });
        await invalidateBankingQueries();
        pushToast({
          tone: "warn",
          title: `Voided Check (${entry.reference || matchedCheckId})`,
          detail: `Check marked void on ${reversalDate} and reversing journal posted.`,
        });
      } else {
        await bomcadApi.reverseJournal(activeTenant, entry.id, {
          date: reversalDate,
          reason,
        });
        await invalidateBankingQueries();
        pushToast({
          tone: "warn",
          title: `Reversed Entry ${entry.id}`,
          detail: `Posted reversing entry on ${reversalDate}.`,
        });
      }
      return true;
    } catch (err) {
      reportApiError(matchedCheckId ? `Void check ${matchedCheckId}` : `Reverse entry ${entry.id}`, err);
      return false;
    } finally {
      setVoidingEntryId(null);
    }
  };

  const openVoidOrReverseConfirm = (entry: JournalEntryWithHumanDesc) => {
    const matchedCheckId = checkByJournalId.get(entry.id)?.check_id;
    setVoidConfirmTarget({
      mode: matchedCheckId ? "void_check" : "reverse_entry",
      label: entry.display_description || entry.reference || matchedCheckId || entry.id,
      entryDate: entry.date,
      amount: entry.total_debit,
      defaultReason: matchedCheckId ? "Voided check" : "Reversed entry",
      onConfirm: (reversalDate, reason) =>
        handleVoidOrReverseEntry(entry, reversalDate, reason),
    });
  };

  const handleExportRegisterCsv = () => {
    const headers = [
      "Date",
      "Ref / Check #",
      "Payee / Description",
      "Category / Offset",
      isLiabilityRegister ? "Charge (+)" : "Payment (-)",
      isLiabilityRegister ? "Payment (-)" : "Deposit (+)",
      "Balance",
    ];
    const rows = registerModel.entries.map((entry) => {
      const delta = parseDecimal(entry.account_delta ?? "0");
      const offsetLines = entry.lines.filter(
        (l) => l.account.toLowerCase() !== registerAccountCode.toLowerCase(),
      );
      const offsetLabel =
        offsetLines.length === 1
          ? `${offsetLines[0].account} ${offsetLines[0].account_name}`
          : offsetLines.length > 1
            ? `Split (${offsetLines.map((l) => l.account).join(", ")})`
            : "";
      const col5Val = isLiabilityRegister
        ? delta > 0
          ? delta.toFixed(2)
          : ""
        : delta < 0
          ? Math.abs(delta).toFixed(2)
          : "";
      const col6Val = isLiabilityRegister
        ? delta < 0
          ? Math.abs(delta).toFixed(2)
          : ""
        : delta > 0
          ? delta.toFixed(2)
          : "";
      const { payee: rowPayee, memo: rowMemo } = resolveRegisterPayeeAndMemo(
        entry as RegisterEntryWithPayee,
        offsetLines,
        liveCheckPayeeByJournalId.get(entry.id),
      );
      return [
        entry.date,
        entry.reference || entry.id,
        rowMemo ? `${rowPayee} — ${rowMemo}` : rowPayee,
        offsetLabel,
        col5Val,
        col6Val,
        entry.running_balance ?? "",
      ];
    });
    exportRowsToCsv(
      `checkbook-${registerAccountCode}-${todayIsoDate()}.csv`,
      headers,
      rows,
    );
    pushToast({
      tone: "ok",
      title: `Exported Checkbook CSV (${countOf(registerModel.entries.length, "entry", "entries")})`,
    });
  };

  const handlePrintRegister = () => {
    const headers = [
      "Date",
      "Ref / Check #",
      "Payee / Description",
      "Category",
      isLiabilityRegister ? "Charge (+)" : "Payment (-)",
      isLiabilityRegister ? "Payment (-)" : "Deposit (+)",
      "Balance",
    ];
    const rows = registerModel.entries.map((entry) => {
      const delta = parseDecimal(entry.account_delta ?? "0");
      const offsetLines = entry.lines.filter(
        (l) => l.account.toLowerCase() !== registerAccountCode.toLowerCase(),
      );
      const offsetLabel =
        offsetLines.length === 1
          ? `${offsetLines[0].account} ${offsetLines[0].account_name}`
          : offsetLines.length > 1
            ? `Split (${offsetLines.length})`
            : "—";
      const col5Str = isLiabilityRegister
        ? delta > 0
          ? formatMoney(delta)
          : "—"
        : delta < 0
          ? formatMoney(Math.abs(delta))
          : "—";
      const col6Str = isLiabilityRegister
        ? delta < 0
          ? formatMoney(Math.abs(delta))
          : "—"
        : delta > 0
          ? formatMoney(delta)
          : "—";
      const { payee: rowPayee, memo: rowMemo } = resolveRegisterPayeeAndMemo(
        entry as RegisterEntryWithPayee,
        offsetLines,
        liveCheckPayeeByJournalId.get(entry.id),
      );
      return [
        entry.date,
        entry.reference || entry.id,
        rowMemo ? `${rowPayee} — ${rowMemo}` : rowPayee,
        offsetLabel,
        col5Str,
        col6Str,
        entry.running_balance !== undefined ? formatMoney(entry.running_balance) : "—",
      ];
    });
    printLedgerTable({
      title: `Checkbook Register — ${registerAccountCode} ${registerAccountMeta?.name ?? ""}`,
      subtitle: `${activeTenant} · Current Balance ${formatMoney(registerModel.closing)}`,
      headers,
      rows,
      rightAlignCols: [4, 5, 6],
    });
  };

  const isExpenseAccountCode = (code: string): boolean => {
    const trimmed = code.trim();
    if (!trimmed) return false;
    const acct = allCoaAccounts.find((a) => a.code === trimmed);
    if (acct) {
      const acctType = acct.accountType.toLowerCase();
      if (acctType.includes("expense") || acctType.includes("cogs")) return true;
      if (
        acctType.includes("revenue") ||
        acctType.includes("income") ||
        acctType.includes("asset") ||
        acctType.includes("liability") ||
        acctType.includes("equity")
      ) {
        return false;
      }
    }
    return trimmed.startsWith("5") || trimmed.startsWith("6") || trimmed.startsWith("7");
  };

  const checkRef = !isLiabilityRegister && parseDecimal(qeDeposit) <= 0 && Boolean(qeRef.trim()) &&
    !/^(ACH|WIRE|EFT|CARD|DEBIT)\b/i.test(qeRef.trim());

  const handleQuickEntrySubmit = async () => {
    const payAmt = Math.max(0, parseDecimal(qePayment));
    const depAmt = Math.max(0, parseDecimal(qeDeposit));
    if (payAmt <= 0 && depAmt <= 0) {
      pushToast({
        tone: "warn",
        title: isLiabilityRegister
          ? "Enter a charge or payment amount"
          : "Enter a payment or deposit amount",
      });
      return;
    }
    const payee = qePayee.trim();
    if (!payee) {
      pushToast({ tone: "warn", title: "Enter a payee or description" });
      return;
    }
    const isDeposit = depAmt > 0 && payAmt <= 0;
    const requiresCategory = !(isLiabilityRegister && isDeposit);
    if (requiresCategory && !qeCategory.trim()) {
      pushToast({ tone: "warn", title: "Choose a category before posting" });
      return;
    }
    const cat = qeCategory.trim() || (isDeposit ? defaultRevenueCode : defaultExpenseCode);
    const isExpenseRefundDeposit = !isLiabilityRegister && isDeposit && isExpenseAccountCode(cat);
    const amt = isDeposit ? depAmt : payAmt;
    const trimmedRef = qeRef.trim();
    const isNumberedCheckPayment = checkRef && qeMethod !== "reference";
    const dims: Record<string, unknown> = {
      ...(qeEnterprise.trim() ? { enterprise: qeEnterprise.trim() } : {}),
      custom: { payee },
    };

    if (!isLiveServerConnected) {
      const catName = allCoaAccounts.find((a) => a.code === cat)?.name ?? `Account ${cat}`;
      const bankName = registerAccountMeta?.name ?? `Account ${registerAccountCode}`;
      handlePreviewRegisterPosted(registerAccountCode, {
        id: `JE-QE-${Date.now().toString().slice(-5)}`,
        date: qeDate,
        description: payee,
        reference:
          trimmedRef ||
          (isDeposit ? (isLiabilityRegister ? "PAYMENT" : "DEPOSIT") : isLiabilityRegister ? "CHARGE" : "PAYMENT"),
        is_reversed: false,
        total_debit: amt.toFixed(2),
        total_credit: amt.toFixed(2),
        account_delta: (isLiabilityRegister ? (isDeposit ? -amt : amt) : isDeposit ? amt : -amt).toFixed(2),
        running_balance: "0.00",
        lines: isDeposit
          ? [
              { account: registerAccountCode, account_name: bankName, debit: amt.toFixed(2), credit: "0.00", memo: payee },
              { account: cat, account_name: catName, debit: "0.00", credit: amt.toFixed(2), memo: payee },
            ]
          : [
              { account: cat, account_name: catName, debit: amt.toFixed(2), credit: "0.00", memo: payee },
              { account: registerAccountCode, account_name: bankName, debit: "0.00", credit: amt.toFixed(2), memo: payee },
            ],
      });
      setQeRef("");
      setQeMethod("handwritten");
      setQePayee("");
      setQePayment("");
      setQeDeposit("");
      pushToast({ tone: "ok", title: `Quick-entered ${payee} (${formatMoney(amt)})` });
      return;
    }

    setQePosting(true);
    try {
      if (isLiabilityRegister) {
        if (isDeposit) {
          const isExpenseLike = !qeCategory.trim() || isExpenseAccountCode(cat);
          const paydownOffset = isExpenseLike
            ? (allCoaAccounts.find((a) => a.role === "bank")?.code ?? "1100")
            : cat;
          await bomcadApi.booksOp(activeTenant, "books.journal.post", {
            entry_id: `QE-PAY-${qeDate.replace(/-/g, "")}-${Date.now().toString().slice(-4)}`,
            date: qeDate,
            reference: trimmedRef || "PAYMENT",
            memo: payee,
            lines: [
              { account: registerAccountCode, debit: amt.toFixed(2), memo: payee, dimensions: dims },
              { account: paydownOffset, credit: amt.toFixed(2), memo: payee },
            ],
          });
        } else {
          await bomcadApi.booksOp(activeTenant, "books.journal.post", {
            entry_id: `QE-CHG-${qeDate.replace(/-/g, "")}-${Date.now().toString().slice(-4)}`,
            date: qeDate,
            reference: trimmedRef || "CHARGE",
            memo: payee,
            lines: [
              { account: cat, debit: amt.toFixed(2), memo: payee, dimensions: dims },
              { account: registerAccountCode, credit: amt.toFixed(2), memo: payee },
            ],
          });
        }
      } else if (isDeposit) {
        await bomcadApi.booksOp(activeTenant, "books.journal.post", {
          entry_id: `QE-DEP-${qeDate.replace(/-/g, "")}-${Date.now().toString().slice(-4)}`,
          date: qeDate,
          reference: trimmedRef || "DEPOSIT",
          memo: payee,
          lines: [
            { account: registerAccountCode, debit: amt.toFixed(2), memo: payee },
            { account: cat, credit: amt.toFixed(2), memo: payee, dimensions: dims },
          ],
        });
      } else if (isNumberedCheckPayment) {
        await bomcadApi.booksOp(activeTenant, "books.checks.write", {
          company: activeCompany,
          issue_method: qeMethod,
          check_number: trimmedRef,
          bank_account_code: registerAccountCode,
          date: qeDate,
          payee_name: payee,
          memo: payee,
          lines: [
            {
              account_code: cat,
              amount: amt.toFixed(2),
              memo: payee,
              ...(qeEnterprise.trim() ? { dimensions: { enterprise: qeEnterprise.trim() } } : {}),
            },
          ],
        });
      } else {
        await bomcadApi.booksOp(activeTenant, "books.journal.post", {
          entry_id: `QE-PMT-${qeDate.replace(/-/g, "")}-${Date.now().toString().slice(-4)}`,
          date: qeDate,
          reference: trimmedRef || "PAYMENT",
          memo: payee,
          lines: [
            { account: cat, debit: amt.toFixed(2), memo: payee, dimensions: dims },
            { account: registerAccountCode, credit: amt.toFixed(2), memo: payee },
          ],
        });
      }
      await invalidateBankingQueries();
      setQeRef("");
      setQeMethod("handwritten");
      setQePayee("");
      setQePayment("");
      setQeDeposit("");
      pushToast({
        tone: "ok",
        title: `Posted ${
          isLiabilityRegister
            ? isDeposit
              ? "Payment"
              : "Charge"
            : isDeposit
              ? isExpenseRefundDeposit
                ? "Expense refund"
                : "Deposit"
              : isNumberedCheckPayment
                ? qeMethod === "queued" ? "Queued check" : "Handwritten check"
                : "Payment"
        }: ${payee} (${formatMoney(amt)})`,
      });
    } catch (err) {
      reportApiError("Quick-entry checkbook posting", err);
    } finally {
      setQePosting(false);
    }
  };

  const openCreateAndMatchDrawer = (line: BankFeedLine) => {
    const suggestion = suggestedCategoryByLineId.get(line.id);
    const category = allCoaAccounts.find(a => a.code !== line.account && a.code === suggestion?.account);
    setCreateMatchLine(line);
    setCreateMatchCategory(category?.code ?? "");
    setCreateMatchMemo(suggestion?.memo || line.payee);
    setSaveAsPayeeRule(false);
  };

  const handleConfirmCreateAndMatch = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!createMatchLine) return;
    const cat = createMatchCategory.trim();
    if (!allCoaAccounts.some(a => a.code === cat && cat !== createMatchLine.account)) {
      pushToast({ tone: "warn", title: "Choose an account for this transaction." });
      return;
    }
    setSubmitting(true);
    try {
      await bomcadApi.booksOp(activeTenant, "books.statements.create_and_match", {
        line_id: createMatchLine.id,
        category_account: cat,
        memo: createMatchMemo.trim() || createMatchLine.payee,
      });
      if (saveAsPayeeRule && createMatchLine.payee.trim()) {
        await bomcadApi.booksOp(activeTenant, "books.statements.rules.upsert", {
          rule_id: `RULE-${Date.now().toString().slice(-5)}`,
          pattern: createMatchLine.payee.trim(),
          match_kind: "contains",
          target_account: cat,
          account_code_filter: createMatchLine.account,
          memo_template: createMatchMemo.trim() || undefined,
          priority: 10,
          active: true,
        });
      }
      await invalidateBankingQueries();
      pushToast({
        tone: "ok",
        title: `Categorized ${createMatchLine.payee} to ${
          allCoaAccounts.find((a) => a.code === cat)?.name ?? cat
        }`,
        detail: saveAsPayeeRule
          ? "Posted journal, matched statement line, and saved payee auto-rule."
          : "Posted journal and marked statement line matched.",
      });
      setCreateMatchLine(null);
    } catch (err) {
      reportApiError(`Categorize ${createMatchLine.payee}`, err);
    } finally {
      setSubmitting(false);
    }
  };

  const handleAddPayeeRule = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!rulePattern.trim() || !ruleTargetAcct.trim()) return;
    setSubmitting(true);
    try {
      await bomcadApi.booksOp(activeTenant, "books.statements.rules.upsert", {
        rule_id: `RULE-${Date.now().toString().slice(-6)}`,
        pattern: rulePattern.trim(),
        match_kind: ruleMatchKind,
        target_account: ruleTargetAcct.trim(),
        account_code_filter: activeAccountCode !== "ALL" ? activeAccountCode : undefined,
        memo_template: ruleMemoTemplate.trim() || undefined,
        priority: 10,
        active: true,
      });
      await invalidateBankingQueries();
      setRulePattern("");
      setRuleMemoTemplate("");
      pushToast({
        tone: "ok",
        title: `Saved Payee Rule "${rulePattern.trim()}" -> GL ${ruleTargetAcct.trim()}`,
      });
    } catch (err) {
      reportApiError("Save payee rule", err);
    } finally {
      setSubmitting(false);
    }
  };

  const handleSyncPlaidFeed = async () => {
    if (!isLiveServerConnected) return;
    setSyncingPlaid(true);
    try {
      const res = await bomcadApi.triggerIntegrationSync(activeTenant, "plaid", {
        account_code: activeAccountCode === "ALL" ? "1100" : activeAccountCode,
      });
      await invalidateBankingQueries();
      pushToast({
        tone: "ok",
        title: `Synced Plaid Bank Feed for GL ${activeAccountCode}`,
        detail: `${countOf(Number(res.imported_count ?? res.synced_count ?? 0), "transaction")} fetched.`,
      });
    } catch (err) {
      reportApiError("Plaid bank feed sync", err);
    } finally {
      setSyncingPlaid(false);
    }
  };

  const handleUploadStatement = async (file: File | null) => {
    if (!file) return;
    const rawContent = await file.text();
    const format = detectStatementFormat(file.name, rawContent);
    const targetAccount = activeAccountCode === "ALL" ? "1100" : activeAccountCode;

    if (isLiveServerConnected) {
      try {
        const payload: ImportStatementOptionsRequest = {
          account_code: targetAccount,
          format,
          raw_content: rawContent,
          source_label: file.name,
        };
        const res = await bomcadApi.booksOp<Record<string, unknown>>(
          activeTenant,
          "books.statements.import",
          payload as unknown as Record<string, unknown>,
        );
        await invalidateBankingQueries();
        setActiveTab("feed");
        const importedCount = Number(res.imported_count ?? 0);
        pushToast({
          tone: "ok",
          title: `Imported ${file.name} into account ${targetAccount}`,
          detail: `${countOf(importedCount, "transaction")} imported from the ${format.toUpperCase()} statement.`,
        });
      } catch (err) {
        reportApiError(`Import ${file.name}`, err);
      }
      return;
    }

    setActiveTab("feed");
    pushToast({ tone: "info", title: "Not saved", detail: "Bomcad isn't connected to your company." });
  };

  const openMatchModal = (line: BankFeedLine) => {
    setMatchModalLine(line);
    const [only] = line.suggestedMatches;
    setMatchJournalId(line.suggestedMatches.length === 1 && only.confidence !== "low" ? only.journal_entry_id : "");
  };

  const openSplitModal = (line: BankFeedLine) => {
    const absAmt = Math.abs(parseDecimal(line.amount));
    const defaultAcct =
      allCoaAccounts.find((a) => a.code !== line.account && (a.code.startsWith("6") || a.code.startsWith("5")))
        ?.code ?? defaultExpenseCode;
    setSplitModalLine(line);
    setSplitMemo(line.payee);
    setSplitRows([
      {
        id: "split-1",
        account_code: defaultAcct,
        amount: absAmt.toFixed(2),
        memo: line.payee,
      },
    ]);
  };

  const openUndepositedModal = (line: BankFeedLine) => {
    setBatchModalLine(line);
    // Auto-select receipts if exact total matches, otherwise let user check receipts
    const targetAmt = Math.abs(parseDecimal(line.amount));
    const totalAll = undepositedReceipts.reduce((s, r) => s + parseDecimal(r.amount), 0);
    if (undepositedReceipts.length > 0 && Math.abs(totalAll - targetAmt) < 0.01) {
      setSelectedReceiptIds(undepositedReceipts.map((r) => r.journal_entry_id));
    } else {
      setSelectedReceiptIds([]);
    }
  };

  const handleConfirmMatch = async () => {
    if (!matchModalLine) return;
    const jeId = matchJournalId.trim();
    if (!jeId) {
      pushToast({ tone: "warn", title: "Choose the entry this bank transaction matches" });
      return;
    }
    setSubmitting(true);
    try {
      await bomcadApi.booksOp(activeTenant, "books.statements.match", {
        line_id: matchModalLine.id,
        journal_entry_id: jeId,
      });
      await invalidateBankingQueries();
      pushToast({
        tone: "ok",
        title: `Matched ${matchModalLine.payee} (${formatMoney(matchModalLine.amount)})`,
      });
      setMatchModalLine(null);
    } catch (err) {
      reportApiError(`Match ${matchModalLine.payee}`, err);
    } finally {
      setSubmitting(false);
    }
  };

  const handleConfirmSplit = async () => {
    if (!splitModalLine) return;
    const cleanedSplits = splitRows
      .map((r) => ({
        account_code: r.account_code.trim(),
        amount: r.amount.trim(),
        memo: r.memo.trim(),
      }))
      .filter((r) => r.account_code.length > 0 && Math.abs(parseDecimal(r.amount)) > 0);

    if (cleanedSplits.length === 0) {
      pushToast({
        tone: "warn",
        title: "At least one split line required",
        detail: "Provide a valid GL account code and non-zero amount.",
      });
      return;
    }

    setSubmitting(true);
    try {
      await bomcadApi.booksOp(activeTenant, "books.statements.split_and_match", {
        line_id: splitModalLine.id,
        splits: cleanedSplits,
        memo: splitMemo.trim(),
      });
      await invalidateBankingQueries();
      pushToast({
        tone: "ok",
        title: `Split & matched ${splitModalLine.payee}`,
        detail: `${countOf(cleanedSplits.length, "split line")} posted.`,
      });
      setSplitModalLine(null);
    } catch (err) {
      reportApiError(`Split & match ${splitModalLine.payee}`, err);
    } finally {
      setSubmitting(false);
    }
  };

  const handleConfirmUndepositedBatch = async () => {
    if (!batchModalLine) return;
    const receiptIds = selectedReceiptIds;
    if (receiptIds.length === 0) {
      pushToast({
        tone: "warn",
        title: "Select at least one Undeposited Funds (1120) receipt",
        detail: "Choose one or more receipts to clear against this bank deposit.",
      });
      return;
    }

    setSubmitting(true);
    try {
      await bomcadApi.booksOp(activeTenant, "books.statements.undeposited_batch", {
        line_id: batchModalLine.id,
        receipt_journal_ids: receiptIds,
      });
      await invalidateBankingQueries();
      pushToast({
        tone: "ok",
        title: `Cleared the undeposited batch for ${batchModalLine.payee}`,
        detail: `Matched ${countOf(receiptIds.length, "receipt")} from Undeposited Funds.`,
      });
      setBatchModalLine(null);
    } catch (err) {
      reportApiError(`Clear the undeposited batch for ${batchModalLine.payee}`, err);
    } finally {
      setSubmitting(false);
    }
  };

  const handleActionClick = (line: BankFeedLine, mode: "match" | "split" | "undeposited") => {
    if (isLiveServerConnected) {
      if (mode === "match") openMatchModal(line);
      else if (mode === "split") openSplitModal(line);
      else openUndepositedModal(line);
      return;
    }

    // Update local preview state immediately when disconnected
    setPreviewLines((prev) =>
      prev.map((l) =>
        l.id === line.id ? { ...l, status: mode === "split" ? "Split" : "Matched" } : l,
      ),
    );
    pushToast({
      tone: "ok",
      title: `${mode === "undeposited" ? "Cleared the undeposited batch for" : mode === "split" ? "Split & matched" : "Matched"} ${line.payee}`,
    });
  };

  const handleUnmatch = async (line: BankFeedLine) => {
    if (isLiveServerConnected) {
      try {
        await bomcadApi.booksOp(activeTenant, "books.statements.unmatch", {
          line_id: line.id,
        });
        await invalidateBankingQueries();
        pushToast({ tone: "info", title: `Unmatched ${line.payee}` });
      } catch (err) {
        reportApiError(`Unmatch ${line.payee}`, err);
      }
      return;
    }

    setPreviewLines((prev) =>
      prev.map((l) => (l.id === line.id ? { ...l, status: "Unmatched" } : l)),
    );
    pushToast({ tone: "info", title: `Unmatched ${line.payee}` });
  };

  const columns = useMemo<ColumnDef<BankFeedLine, unknown>[]>(
    () => [
      { accessorKey: "date", header: "Date", cell: ({ row }) => <span className="date-cell num">{row.original.date}</span> },
      { accessorKey: "account", header: "Account", cell: ({ row }) => <span className="num">{row.original.account}</span> },
      {
        accessorKey: "payee",
        header: "Payee and memo",
        cell: ({ row }) => (
          <div>
            <div style={{ fontWeight: 600 }}>{row.original.payee}</div>
            <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
              {row.original.memo}
              {row.original.suggestedRule ? `${row.original.memo ? " · " : ""}${row.original.suggestedRule}` : ""}
            </div>
          </div>
        ),
      },
      {
        accessorKey: "amount",
        header: "Amount",
        meta: { align: "right" },
        cell: ({ row }) => (
          <span className={`money ${parseDecimal(row.original.amount) < 0 ? "money-neg" : "money-pos"}`}>
            {formatMoney(row.original.amount)}
          </span>
        ),
      },
      {
        accessorKey: "status",
        header: "Status",
        cell: ({ row }) => (
          <span
            className={`status-signal ${
              row.original.status === "Unmatched" ? "warn" : "ok"
            }`}
          >
            <span className="dot" />
            <span>
              {row.original.status === "Unmatched"
                ? "To match"
                : row.original.status === "Undeposited Batch"
                  ? "Deposit"
                  : row.original.status}
            </span>
          </span>
        ),
      },
      {
        id: "actions",
        header: "Actions",
        meta: { align: "right" },
        cell: ({ row }) => {
          const l = row.original;
          if (sample) {
            const journalId = l.matchedJournalId;
            return journalId ? <RowActionMenu primary={{
              label: "Open matched entry",
              onClick: () => void openMatchedEntry(l, journalId),
            }} /> : null;
          }
          const canBatch1120Live =
            isLiveServerConnected &&
            l.status === "Unmatched" &&
            parseDecimal(l.amount) > 0 &&
            undepositedReceipts.length > 0;
          const disabled = !caps.can_post_journal;

          if (l.status === "Matched" || l.status === "Split") {
            return (
              <RowActionMenu
                menuLabel={`Actions for ${l.payee}`}
                primary={{
                  label: "Unmatch",
                  disabled,
                  onClick: () => void handleUnmatch(l),
                }}
              />
            );
          }

          if (l.status === "Undeposited Batch") {
            return (
              <RowActionMenu
                menuLabel={`Actions for ${l.payee}`}
                primary={{
                  label: "Batch Clear 1120",
                  disabled,
                  onClick: () => handleActionClick(l, "undeposited"),
                }}
              />
            );
          }

          if (canBatch1120Live) {
            return (
              <RowActionMenu
                menuLabel={`Actions for ${l.payee}`}
                primary={{
                  label: "Batch Clear 1120",
                  disabled,
                  onClick: () => handleActionClick(l, "undeposited"),
                }}
                secondary={{
                  label: "Match",
                  disabled,
                  onClick: () => handleActionClick(l, "match"),
                }}
                overflow={[
                  {
                    label: "Categorize",
                    disabled,
                    onClick: () => openCreateAndMatchDrawer(l),
                    testId: `categorize-line-btn-${l.id}`,
                  },
                  {
                    label: "Split",
                    disabled,
                    onClick: () => handleActionClick(l, "split"),
                  },
                ]}
              />
            );
          }

          return (
            <RowActionMenu
              menuLabel={`Actions for ${l.payee}`}
              primary={{
                label: "Match",
                disabled,
                onClick: () => handleActionClick(l, "match"),
              }}
              secondary={
                isLiveServerConnected
                  ? {
                      label: "Categorize",
                      disabled,
                      onClick: () => openCreateAndMatchDrawer(l),
                      testId: `categorize-line-btn-${l.id}`,
                    }
                  : {
                      label: "Split",
                      disabled,
                      onClick: () => handleActionClick(l, "split"),
                    }
              }
              overflow={
                isLiveServerConnected
                  ? [
                      {
                        label: "Split",
                        disabled,
                        onClick: () => handleActionClick(l, "split"),
                      },
                    ]
                  : undefined
              }
            />
          );
        },
      },
    ],
    [
      sample,
      isLiveServerConnected,
      activeTenant,
      allCoaAccounts,
      undepositedReceipts,
      suggestedCategoryByLineId,
      caps.can_post_journal,
    ],
  );

  const matchedJournalIds = useMemo(() => {
    const set = new Set<string>();
    for (const line of lines) {
      if ((line.status === "Matched" || line.status === "Split") && line.matchedJournalId) {
        set.add(line.matchedJournalId);
      }
    }
    return set;
  }, [lines]);

  const isEntryCleared = (entry: JournalEntryWithHumanDesc, indexInList: number): boolean => {
    if (entry.cleared_on || matchedJournalIds.has(entry.id)) return true;
    if (!liveAuthenticated && !inBrowserSample) {
      return indexInList >= 2;
    }
    return false;
  };

  const filteredRegisterEntries = useMemo(() => {
    return registerModel.entries.filter((entry, idx) => {
      const delta = normalizeZero(parseDecimal(entry.account_delta ?? "0"));
      const offsetLines = entry.lines.filter(
        (l) => l.account.toLowerCase() !== registerAccountCode.toLowerCase(),
      );
      const cleared = isEntryCleared(entry, idx);
      if (regFilterChip === "uncleared") {
        return !cleared && !entry.is_reversed && !entry.reverses_entry_id &&
          !/^OPEN[:-]/i.test(entry.reference) && !/^(JE-)?OPEN-/i.test(entry.id);
      }
      if (regFilterChip === "splits") return offsetLines.length > 1;
      if (regFilterChip === "payments") return isLiabilityRegister ? delta > 0 : delta < 0;
      if (regFilterChip === "deposits") return isLiabilityRegister ? delta < 0 : delta > 0;
      return true;
    });
  }, [registerModel.entries, regFilterChip, registerAccountCode, isLiabilityRegister, matchedJournalIds, liveAuthenticated]);

  const qeDepositEntered = !isLiabilityRegister && parseDecimal(qeDeposit) > 0;
  const qeDepositToExpense =
    qeDepositEntered && Boolean(qeCategory.trim()) && isExpenseAccountCode(qeCategory);

  const quickEntryCategoryOptions = useMemo(() => {
    const base =
      isLiveServerConnected || allCoaAccounts.length > 0
        ? allCoaAccounts
            .filter((a) => a.code !== registerAccountCode)
            .map((a) => ({ code: a.code, name: a.name }))
        : [
            { code: "6280", name: "Farm Supplies" },
            { code: "6300", name: "Operating Expenses" },
            { code: "6190", name: "Gasoline, Fuel & Oil" },
            { code: "4120", name: "Grain & Crop Sales" },
            { code: "4000", name: "Sales Revenue" },
          ];
    const list = qeDepositEntered
      ? [
          ...base.filter((o) => !isExpenseAccountCode(o.code)),
          ...base.filter((o) => isExpenseAccountCode(o.code)),
        ]
      : base;
    if (!isLiveServerConnected && qeCategory && !list.some((o) => o.code === qeCategory)) {
      return [{ code: qeCategory, name: `Account ${qeCategory}` }, ...list];
    }
    return list;
  }, [allCoaAccounts, registerAccountCode, qeCategory, qeDepositEntered, isLiveServerConnected]);

  const registerIncludeYear = useMemo(() => {
    const years = new Set<string>();
    for (const entry of filteredRegisterEntries) {
      const y = entry.date?.trim().slice(0, 4);
      if (y && /^\d{4}$/.test(y)) years.add(y);
    }
    if (years.size > 1) return true;
    if (years.size === 1) {
      return Array.from(years)[0] !== String(new Date().getFullYear());
    }
    return false;
  }, [filteredRegisterEntries]);

  const todayDate = todayIsoDate();
  const latestRegisterEntryDate = useMemo(() => {
    let latest = "";
    for (const entry of registerModel.entries) {
      if (entry.date && entry.date > latest) latest = entry.date;
    }
    return latest;
  }, [registerModel.entries]);

  const hasPostDatedEntries = Boolean(
    !regTo && latestRegisterEntryDate && latestRegisterEntryDate > todayDate,
  );

  const registerBalanceAsOfToday = useMemo(() => {
    if (!hasPostDatedEntries) return null;
    const onOrBeforeToday = registerModel.entries.find(
      (entry) => entry.date && entry.date <= todayDate && entry.running_balance !== undefined,
    );
    return onOrBeforeToday?.running_balance ?? null;
  }, [hasPostDatedEntries, registerModel.entries, todayDate]);

  const hasVisibleOpeningRow = useMemo(
    () =>
      filteredRegisterEntries.some(
        (e) => /^OPEN[:-]/i.test(e.reference || "") || /^OPEN[:-]/i.test(e.id || ""),
      ),
    [filteredRegisterEntries],
  );

  const accountChecks = useMemo(
    () => allChecks.filter(c => c.bank_account_code === registerAccountCode),
    [allChecks, registerAccountCode],
  );

  useEffect(() => { setSelectedCheckIds([]); }, [activeTenant, activeCompany, registerAccountCode]);

  const checksIncludeYear = useMemo(() => {
    const years = new Set<string>();
    for (const chk of accountChecks) {
      const y = chk.date?.trim().slice(0, 4);
      if (y && /^\d{4}$/.test(y)) years.add(y);
    }
    if (years.size > 1) return true;
    if (years.size === 1) {
      return Array.from(years)[0] !== String(new Date().getFullYear());
    }
    return false;
  }, [accountChecks]);

  const queuedChecks = accountChecks.filter(c => c.queued);
  const selectedChecks = queuedChecks.filter(c => selection.includes(c.check_id));

  const splitTargetAmt = splitModalLine ? Math.abs(parseDecimal(splitModalLine.amount)) : 0;
  const splitCurrentSum = splitRows.reduce((s, r) => s + parseDecimal(r.amount), 0);
  const splitRemaining = Math.round((splitTargetAmt - splitCurrentSum) * 100) / 100;

  const batchTargetAmt = batchModalLine ? Math.abs(parseDecimal(batchModalLine.amount)) : 0;
  const batchSelectedSum = undepositedReceipts
    .filter((r) => selectedReceiptIds.includes(r.journal_entry_id))
    .reduce((s, r) => s + parseDecimal(r.amount), 0);

  const unmatchedCount = lines.filter((l) => l.status === "Unmatched").length;

  if (inBrowserSample && !sample) return orchard.isError
    ? <p role="alert">Couldn’t open the sample checkbook. <button className="btn-link" onClick={() => void orchard.retry()}>Try again</button></p>
    : <p className="cell-muted">Opening checkbook…</p>;

  return (
    <>
      <div className="page-header">
        <div className="page-header-left" style={{ gap: 10 }}>
          <h1 className="page-title">Checkbook</h1>
          {sample ? <span className="cell-muted">{registerAccountMeta?.name}</span> : <select
            className="select"
            style={{ width: "auto", minWidth: 185, maxWidth: 240, fontWeight: 550, height: 30, padding: "3px 26px 3px 9px" }}
            aria-label="Bank or card account selector"
            data-testid="banking-account-select"
            value={activeTab === "feed" ? activeAccountCode : registerAccountCode}
            onChange={(e) => { leaveRecord(); setSelectedAccount(e.target.value); }}
          >
            {!isLiveServerConnected && activeTab === "feed" && (
              <option value="ALL">All accounts</option>
            )}
            {reconcilableAccounts.map((acct) => (
              <option key={acct.code} value={acct.code}>
                {acct.name} ({acct.code})
              </option>
            ))}
          </select>}
          {activeTab !== "cash" && <div
            className="hero-balance"
            data-testid="checkbook-current-balance"
            style={{ alignItems: "center", gap: 8 }}
            title={
              hasPostDatedEntries
                ? `Full register balance through ${latestRegisterEntryDate} (includes post-dated entries).${
                    registerBalanceAsOfToday !== null
                      ? ` Balance as of ${todayDate}: ${formatMoney(registerBalanceAsOfToday)}.`
                      : ""
                  }`
                : `Register balance as of ${regTo || todayDate}`
            }
          >
            <strong
              className={`money ${
                normalizeZero(parseDecimal(registerModel.closing)) < 0 ? "money-neg" : ""
              }`}
            >
              {formatMoney(registerModel.closing)}
            </strong>
            {hasPostDatedEntries ? (
              <span
                style={{
                  display: "inline-flex",
                  flexDirection: "column",
                  lineHeight: 1.22,
                  fontSize: 11.5,
                }}
              >
                <span>full register (incl. post-dated)</span>
                {registerBalanceAsOfToday !== null && (
                  <span className="num" style={{ color: "var(--ink-secondary)" }}>
                    {formatMoney(registerBalanceAsOfToday)} as of {todayDate}
                  </span>
                )}
              </span>
            ) : (
              <span>as of {regTo || todayDate}</span>
            )}
          </div>}
        </div>
        {activeTab !== "cash" && !(sample && activeTab === "feed") && <div className="page-actions">
          {(sample || caps.can_post_journal) && (
              <button
                type="button"
                className="btn"
                onClick={() => setRecordDepositOpen(true)}
                data-testid="checkbook-record-deposit-btn"
              >
                Deposit
              </button>
          )}
          {!sample && caps.can_post_journal && (
            <button type="button" className="btn" onClick={() => setTransferOpen(true)} data-testid="checkbook-transfer-btn">
              Transfer
            </button>
          )}
          {(sample || caps.can_post_journal) && (
            <button type="button" className="btn btn-primary" onClick={() => setWriteCheckOpen(true)} data-testid="checkbook-write-check-btn">
              Write check
            </button>
          )}
          <label
            className={activeTab === "feed" ? "btn btn-primary" : "btn"}
            style={{
              display: activeTab === "feed" ? "inline-flex" : "none",
              cursor: caps.can_post_journal ? "pointer" : "not-allowed",
              opacity: caps.can_post_journal ? 1 : 0.55,
            }}
          >
            <Upload size={13} />
            <span>Upload OFX / CSV</span>
            <input
              type="file"
              accept=".ofx,.qfx,.qbo,.csv,.jsonl,.json"
              hidden
              disabled={!caps.can_post_journal}
              onChange={(e) => {
                const file = e.target.files?.[0] ?? null;
                e.currentTarget.value = "";
                void handleUploadStatement(file);
              }}
            />
          </label>
          <RowActionMenu
            menuLabel="More banking tools"
            overflow={[
              ...(!sample && caps.can_post_journal
                ? [
                    {
                      label: "Opening balances",
                      onClick: () => setOpeningBalOpen(true),
                      testId: "checkbook-opening-balances-btn",
                    },
                  ]
                : []),
              {
                label: "Export register CSV",
                onClick: handleExportRegisterCsv,
                disabled: registerModel.entries.length === 0,
                testId: "checkbook-export-csv-btn",
              },
              {
                label: "Print register",
                onClick: handlePrintRegister,
                disabled: registerModel.entries.length === 0,
                testId: "checkbook-print-btn",
              },
              ...(liveAuthenticated
                ? [
                    {
                      label: `Payee rules (${payeeRules.length})`,
                      onClick: () => setRulesDrawerOpen(true),
                      dividerBefore: true,
                      testId: "banking-rules-btn",
                    },
                    {
                      label: "Reconcile bank feed",
                      onClick: () => setReconcileDrawerOpen(true),
                      testId: "banking-reconcile-lock-btn",
                    },
                    ...(plaidConfigured
                      ? [
                          {
                            label: syncingPlaid ? "Syncing bank…" : "Sync bank feed",
                            onClick: () => void handleSyncPlaidFeed(),
                            disabled: syncingPlaid,
                            testId: "banking-plaid-sync-btn",
                          },
                        ]
                      : []),
                  ]
                : []),
            ]}
          />
        </div>}
      </div>

      <div className="subtabs" role="tablist" aria-label="Checkbook and Bank sections">
        <button
          type="button"
          role="tab"
          aria-selected={activeTab === "register"}
          className={`subtab${activeTab === "register" ? " active" : ""}`}
          onClick={() => { leaveRecord(); setActiveTab("register"); }}
          data-testid="tab-checkbook-register"
        >
          Register
        </button>
        {(liveAuthenticated || sample) && <button type="button" role="tab"
          aria-selected={activeTab === "cash"} className={`subtab${activeTab === "cash" ? " active" : ""}`}
          onClick={() => { leaveRecord(); setActiveTab("cash"); }}>Cash plan</button>}
        {!sample && <button
          type="button"
          role="tab"
          aria-selected={activeTab === "paper"}
          className={`subtab${activeTab === "paper" ? " active" : ""}`}
          onClick={() => { leaveRecord(); setActiveTab("paper"); }}
          data-testid="tab-paper-reconcile"
        >
          Reconcile
        </button>}
        {(!inBrowserSample || lines.length > 0) && <button
          type="button"
          role="tab"
          aria-selected={activeTab === "feed"}
          className={`subtab${activeTab === "feed" ? " active" : ""}`}
          onClick={() => { leaveRecord(); setActiveTab("feed"); }}
          data-testid="tab-bank-feed-recon"
        >
          <span>Bank feed</span>
          {unmatchedCount > 0 && (
            <span className="badge badge-orange num" style={{ marginLeft: 2 }}>
              {unmatchedCount}
            </span>
          )}
        </button>}
        {!sample && <button
          type="button"
          role="tab"
          aria-selected={activeTab === "checks"}
          className={`subtab${activeTab === "checks" ? " active" : ""}`}
          onClick={() => { leaveRecord(); setActiveTab("checks"); }}
          data-testid="tab-checks-batch-print"
        >
          <span>Checks</span>
          {queuedChecks.length > 0 && (
            <span className="badge badge-neutral num" style={{ marginLeft: 2 }}>
              {queuedChecks.length}
            </span>
          )}
        </button>}
      </div>

      {activeTab === "cash" && (registerAccountMeta?.role === "bank" ?
        <CashPlanView account={registerAccountCode} name={registerAccountMeta.name}
          sampleBalance={sample ? sample.register[0]?.running_balance ?? "0" : undefined}/> :
        <p role="status">{accountsQuery.isLoading ? "Reading accounts…" : "Choose a bank account to plan cash."}</p>)}

      {request && match?.kind === "choose" && (
        <div className="banner banner-info" role="status">
          <strong>Which account should open for this transaction?</strong>
          {reconcilableAccounts.filter(a => match.accounts.includes(a.code)).map(a => (
            <button key={a.code} className="btn" onClick={() => setRequest({ ...request, account: a.code })}>
              {a.name} ({a.code})
            </button>
          ))}
        </div>
      )}

      {isLiveServerConnected && !authUser && (
        <div
          className="banner banner-warn"
          data-testid="banking-auth-banner"
          style={{ justifyContent: "space-between", alignItems: "center" }}
        >
          <div style={{ display: "flex", alignItems: "center", gap: 10 }}>
            <LogIn size={16} style={{ color: "var(--status-orange)", flexShrink: 0 }} />
            <div>
              <strong>Sign in to view your checkbook and bank feeds</strong> — connect your session to load transactions for{" "}
              <span className="mono">{activeTenant}</span>.
            </div>
          </div>
          <button type="button" className="btn btn-primary" onClick={() => setAuthModalOpen(true)}>
            Sign In
          </button>
        </div>
      )}

      {/* ===================================================================
       * SCREEN 1 (DEFAULT): CHECKBOOK REGISTER (Mercury Ledger Layout)
       * =================================================================== */}
      {activeTab === "register" && (
        <div
          style={{ display: "flex", flexDirection: "column", gap: 10 }}
          data-testid="checkbook-register-view"
        >
          {liveAuthenticated && registerQuery.error && (
            <LoadErrorBanner
              what="the checkbook register"
              error={registerQuery.error}
              testId="checkbook-error-banner"
              onRetry={() => void registerQuery.refetch()}
            />
          )}

          {(registerModel.entries.length > 0 ||
            Boolean(regSearch || regFrom || regTo || regIncludeReversed) ||
            regFilterChip !== "all") && (
          <div className="filter-bar">
            <div className="segmented" role="group" aria-label="Register filter">
              {(
                [
                  ["all", "All"],
                  ["uncleared", "Uncleared"],
                  ["splits", "Splits"],
                  ["payments", isLiabilityRegister ? "Charges" : "Payments"],
                  ["deposits", isLiabilityRegister ? "Payments" : "Deposits"],
                ] as const
              ).filter(([key]) => !sample || key !== "uncleared").map(([key, label]) => (
                <button
                  key={key}
                  type="button"
                  className={regFilterChip === key ? "active" : ""}
                  onClick={() => setRegFilterChip(key)}
                >
                  {label}
                </button>
              ))}
            </div>

            <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
              <div className="table-search" style={{ width: 176 }}>
                <Search size={13} style={{ flexShrink: 0 }} />
                <input
                  type="search"
                  placeholder="Search register…"
                  value={regSearch}
                  onChange={(e) => setRegSearch(e.target.value)}
                  data-testid="checkbook-search-input"
                  aria-label="Search checkbook register"
                />
              </div>
              <button
                type="button"
                className="btn"
                style={{
                  minHeight: 28,
                  height: 28,
                  padding: "0 10px",
                  fontSize: 12,
                  color: regFrom || regTo || showDateFilter ? "var(--ink-primary)" : "var(--ink-secondary)",
                }}
                onClick={() => setShowDateFilter((v) => !v)}
                aria-expanded={showDateFilter || Boolean(regFrom || regTo)}
              >
                {regFrom || regTo
                  ? `${regFrom ? formatShortDate(regFrom) : "Start"} – ${regTo ? formatShortDate(regTo) : "End"}`
                  : "Date range"}
              </button>
              {!sample && <label
                style={{
                  display: "inline-flex",
                  alignItems: "center",
                  gap: 5,
                  fontSize: 12,
                  color: "var(--ink-muted)",
                  cursor: "pointer",
                  whiteSpace: "nowrap",
                }}
              >
                <input
                  type="checkbox"
                  checked={regIncludeReversed}
                  onChange={(e) => setRegIncludeReversed(e.target.checked)}
                  data-testid="checkbook-include-reversed"
                />
                <span>Show reversed</span>
              </label>}
              {(regSearch || regFrom || regTo || regFilterChip !== "all") && (
                <button
                  type="button"
                  className="btn btn-ghost"
                  style={{ minHeight: 28, padding: "3px 8px", fontSize: 12 }}
                  onClick={() => {
                    setRegSearch("");
                    setRegFrom("");
                    setRegTo("");
                    setShowDateFilter(false);
                    setRegFilterChip("all");
                  }}
                >
                  Reset
                </button>
              )}
              {!sample && caps.can_post_journal && (
                <button
                  type="button"
                  className="btn btn-ghost"
                  style={{
                    minHeight: 28,
                    padding: "3px 8px",
                    fontSize: 12,
                    color: showQuickEntry ? "var(--ink-muted)" : "var(--accent-ink)",
                    fontWeight: 450,
                  }}
                  onClick={() => setShowQuickEntry((v) => !v)}
                  data-testid="checkbook-toggle-quick-entry"
                >
                  {showQuickEntry ? "Hide quick entry" : "+ Quick entry"}
                </button>
              )}
            </div>
          </div>
          )}

          {(showDateFilter || regFrom || regTo) && (
            <div style={{ display: "flex", alignItems: "center", gap: 10, flexWrap: "wrap" }}>
              <label
                style={{
                  display: "inline-flex",
                  alignItems: "center",
                  gap: 6,
                  fontSize: 12,
                  color: "var(--ink-muted)",
                }}
              >
                <span>From</span>
                <input
                  type="date"
                  className="input num"
                  style={{ width: 132, height: 28, fontSize: 12 }}
                  value={regFrom}
                  onChange={(e) => setRegFrom(e.target.value)}
                  aria-label="Register start date"
                  data-testid="checkbook-from-date"
                />
              </label>
              <label
                style={{
                  display: "inline-flex",
                  alignItems: "center",
                  gap: 6,
                  fontSize: 12,
                  color: "var(--ink-muted)",
                }}
              >
                <span>To</span>
                <input
                  type="date"
                  className="input num"
                  style={{ width: 132, height: 28, fontSize: 12 }}
                  value={regTo}
                  onChange={(e) => setRegTo(e.target.value)}
                  aria-label="Register end date"
                  data-testid="checkbook-to-date"
                />
              </label>
            </div>
          )}

          <div className="table-wrap" data-testid="checkbook-register-table">
            <table className="data-table stack-on-phone checkbook-register" style={{ width: "100%", tableLayout: "fixed" }}>
              <colgroup>
                <col style={{ width: showQuickEntry ? 146 : registerIncludeYear ? 104 : 76 }} />
                <col style={{ width: 86 }} />
                <col />
                <col style={{ width: 188 }} />
                <col style={{ width: 114 }} />
                <col style={{ width: 106 }} />
                <col style={{ width: 60 }} />
              </colgroup>
              <thead>
                <tr>
                  <th>Date</th>
                  <th>Ref</th>
                  <th>Payee &amp; Memo</th>
                  <th>Category</th>
                  <th className="align-right">Amount</th>
                  <th className="align-right">Balance</th>
                  <th className="align-right" aria-label="Status and actions" />
                </tr>
              </thead>
              <tbody>
                {showQuickEntry && (
                  <tr
                    data-testid="checkbook-quick-entry-row"
                    className="quick-entry-row"
                    style={{ background: "var(--bg-subtle)" }}
                    onKeyDown={(e) => {
                      if (e.key === "Enter" && !e.shiftKey) {
                        e.preventDefault();
                        void handleQuickEntrySubmit();
                      }
                    }}
                  >
                    <td className="quick-entry-date">
                      <input
                        type="date"
                        className="input num"
                        value={qeDate}
                        onChange={(e) => setQeDate(e.target.value)}
                        aria-label="Quick entry date"
                        data-testid="quick-entry-date"
                        title={`Entry date (${qeDate})`}
                        disabled={!caps.can_post_journal}
                        style={{
                          width: "100%",
                          height: 28,
                          padding: "2px 6px",
                          fontSize: 12,
                          color: "var(--ink-primary)",
                        }}
                      />
                    </td>
                    <td className="quick-entry-ref">
                      <input
                        className="input num"
                        style={{ width: "100%", height: 28, padding: "2px 6px", fontSize: 12 }}
                        placeholder="Ref / #"
                        value={qeRef}
                        onChange={(e) => setQeRef(e.target.value)}
                        aria-label="Quick entry check number"
                        data-testid="quick-entry-ref"
                        disabled={!caps.can_post_journal}
                      />
                    </td>
                    <td>
                      <input
                        className="input"
                        style={{ width: "100%", height: 28, padding: "2px 8px", fontSize: 12.5 }}
                        placeholder="Payee or description…"
                        value={qePayee}
                        onChange={(e) => setQePayee(e.target.value)}
                        aria-label="Quick entry payee"
                        data-testid="quick-entry-payee"
                        disabled={!caps.can_post_journal}
                      />
                      {checkRef && (
                        <select
                          className="select"
                          aria-label="How to record the payment"
                          style={{ height: 24, marginTop: 4, paddingBlock: 0, fontSize: 12, maxWidth: "100%" }}
                          value={qeMethod}
                          onChange={e => setQeMethod(e.target.value === "queued" ? "queued" : e.target.value === "reference" ? "reference" : "handwritten")}
                          disabled={!caps.can_post_journal}
                        >
                          <option value="handwritten">Handwritten check</option>
                          <option value="queued">Queue check for printing</option>
                          <option value="reference">Payment reference</option>
                        </select>
                      )}
                    </td>
                    <td>
                      <div className="quick-entry-stack">
                        <select
                          className="select"
                          style={{
                            width: "100%",
                            height: 28,
                            padding: "2px 24px 2px 7px",
                            fontSize: 12,
                            color: qeCategory ? "var(--ink-primary)" : "var(--ink-faint)",
                          }}
                          value={qeCategory}
                          onChange={(e) => setQeCategory(e.target.value)}
                          aria-label="Quick entry category"
                          data-testid="quick-entry-category"
                          disabled={!caps.can_post_journal}
                        >
                          <option value="">Category</option>
                          {quickEntryCategoryOptions.map((opt) => (
                            <option key={opt.code} value={opt.code}>
                              {opt.name}
                            </option>
                          ))}
                        </select>
                        {qeDepositToExpense && (
                          <span
                            data-testid="quick-entry-expense-refund-hint"
                            style={{
                              fontSize: 10.5,
                              color: "var(--ink-muted)",
                              lineHeight: 1.25,
                              paddingLeft: 2,
                            }}
                          >
                            Expense refund · credits expense account
                          </span>
                        )}
                        <input
                          className="input"
                          style={{ width: "100%", height: 24, padding: "1px 7px", fontSize: 11.5 }}
                          placeholder="Enterprise (optional)"
                          value={qeEnterprise}
                          onChange={(e) => setQeEnterprise(e.target.value)}
                          aria-label="Quick entry enterprise"
                          disabled={!caps.can_post_journal}
                        />
                      </div>
                    </td>
                    <td>
                      <div className="quick-entry-stack">
                        <input
                          className="input num"
                          style={{
                            width: "100%",
                            height: 28,
                            padding: "2px 7px",
                            fontSize: 12,
                            textAlign: "right",
                          }}
                          placeholder={isLiabilityRegister ? "+ Charge" : "− Payment"}
                          value={qePayment}
                          onChange={(e) => {
                            setQePayment(e.target.value);
                            if (e.target.value) setQeDeposit("");
                          }}
                          aria-label={isLiabilityRegister ? "Quick entry charge" : "Quick entry payment"}
                          title={
                            isLiabilityRegister
                              ? "Charge (increases card or line-of-credit balance)"
                              : "Payment (reduces bank balance)"
                          }
                          data-testid="quick-entry-payment"
                          disabled={!caps.can_post_journal}
                        />
                        <input
                          className="input num"
                          style={{
                            width: "100%",
                            height: 24,
                            padding: "1px 7px",
                            fontSize: 11.5,
                            textAlign: "right",
                          }}
                          placeholder={isLiabilityRegister ? "− Payment" : "+ Deposit"}
                          value={qeDeposit}
                          onChange={(e) => {
                            const nextVal = e.target.value;
                            const wasDeposit = parseDecimal(qeDeposit) > 0;
                            setQeDeposit(nextVal);
                            if (nextVal) {
                              setQePayment("");
                              if (
                                !isLiabilityRegister &&
                                !wasDeposit &&
                                parseDecimal(nextVal) > 0 &&
                                isExpenseAccountCode(qeCategory)
                              ) {
                                setQeCategory("");
                              }
                            }
                          }}
                          aria-label={isLiabilityRegister ? "Quick entry payment" : "Quick entry deposit"}
                          title={
                            isLiabilityRegister
                              ? "Payment (reduces card or line-of-credit balance)"
                              : "Deposit (increases bank balance)"
                          }
                          data-testid="quick-entry-deposit"
                          disabled={!caps.can_post_journal}
                        />
                      </div>
                    </td>
                    <td className="align-right num quick-entry-balance">—</td>
                    <td className="align-right quick-entry-post">
                      <button
                        type="button"
                        className="btn"
                        style={{ height: 28, minHeight: 28, padding: "0 10px", fontSize: 12 }}
                        disabled={
                          qePosting ||
                          !caps.can_post_journal ||
                          (!qeCategory.trim() && !(isLiabilityRegister && parseDecimal(qeDeposit) > 0))
                        }
                        onClick={() => void handleQuickEntrySubmit()}
                        title={
                          !qeCategory.trim() && !(isLiabilityRegister && parseDecimal(qeDeposit) > 0)
                            ? "Select a category to post"
                            : "Post entry (Enter)"
                        }
                        data-testid="quick-entry-submit-btn"
                      >
                        {qePosting ? "…" : "Post"}
                      </button>
                    </td>
                  </tr>
                )}
                {liveAuthenticated && registerQuery.isLoading && registerModel.entries.length === 0 ? (
                  <tr>
                    <td colSpan={7} style={{ textAlign: "center", color: "var(--ink-muted)", padding: 20 }}>
                      Loading…
                    </td>
                  </tr>
                ) : filteredRegisterEntries.length === 0 ? (
                  <tr>
                    <td colSpan={7} style={{ textAlign: "center", color: "var(--ink-muted)", padding: 24 }}>
                      {regSearch || regFrom || regTo || regFilterChip !== "all"
                        ? "Nothing here matches these filters."
                        : `No checks or deposits in ${registerAccountMeta?.name ?? "this account"} yet.`}
                    </td>
                  </tr>
                ) : (
                  filteredRegisterEntries.map((entry, idx) => {
                    const delta = normalizeZero(parseDecimal(entry.account_delta ?? "0"));
                    const offsetLines = entry.lines.filter(
                      (l) => l.account.toLowerCase() !== registerAccountCode.toLowerCase(),
                    );
                    const primaryOffset =
                      offsetLines.length === 1
                        ? offsetLines[0].account_name || `Account ${offsetLines[0].account}`
                        : offsetLines.length > 1
                          ? `Split (${offsetLines.length})`
                          : "—";
                    const offsetTooltip =
                      offsetLines.length === 1
                        ? `${offsetLines[0].account_name} (${offsetLines[0].account})`
                        : offsetLines.length > 1
                          ? offsetLines.map((l) => `${l.account_name} (${l.account})`).join(", ")
                          : undefined;
                    const splitSummaryNames =
                      offsetLines.length > 1
                        ? offsetLines
                            .map((l) => l.account_name || `Account ${l.account}`)
                            .slice(0, 4)
                            .join(", ")
                        : null;
                    const isSelected = selectedRegisterId === entry.id;
                    const matchedCheck = checkByJournalId.get(entry.id);
                    const {
                      payee: rowPayee,
                      memo: displayMemo,
                    } = resolveRegisterPayeeAndMemo(
                      entry as RegisterEntryWithPayee,
                      offsetLines,
                      liveCheckPayeeByJournalId.get(entry.id),
                    );
                    const displayRef = formatCheckbookRef(entry.reference);
                    const cleared = isEntryCleared(entry, idx);
                    const isInflow = isLiabilityRegister ? delta < 0 : delta > 0;

                    return (
                      <tr
                        key={entry.id}
                        className={isSelected ? "register-entry selected" : "register-entry"}
                        style={{
                          cursor: "pointer",
                          opacity: entry.is_reversed ? 0.58 : 1,
                        }}
                        tabIndex={0}
                        onKeyDown={(e) => {
                          if (e.currentTarget === e.target && (e.key === "Enter" || e.key === " ")) {
                            e.preventDefault(); inspectRegisterEntry(entry);
                          }
                        }}
                        onClick={() => inspectRegisterEntry(entry)}
                      >
                        <td
                          className="date-cell num register-date"
                          style={{ color: "var(--ink-secondary)" }}
                          title={entry.date}
                        >
                          {formatShortDate(entry.date, registerIncludeYear)}
                        </td>
                        <td
                          className={
                            displayRef === "—" && !entry.is_reversed && !entry.reverses_entry_id
                              ? "num register-ref is-empty"
                              : "num register-ref"
                          }
                          style={{
                            color: displayRef === "—" ? "var(--ink-faint)" : "var(--ink-secondary)",
                            fontSize: "var(--fs-sm)",
                          }}
                        >
                          <div style={{ overflowWrap: "anywhere" }}>{displayRef}</div>
                          {entry.is_reversed && <div className="cell-muted">Reversed</div>}
                          {entry.reverses_entry_id && !entry.is_reversed && <div className="cell-muted">Reversal</div>}
                        </td>
                        <td
                          className="register-payee"
                          style={{ minWidth: 0 }}
                          title={displayMemo ? `${rowPayee} — ${displayMemo}` : rowPayee}
                        >
                          <div style={{ minWidth: 0, display: "flex", flexDirection: "column", gap: 1 }}>
                            <span className="cell-focal" style={{ display: "block" }}>
                              {rowPayee}
                            </span>
                            {displayMemo && (
                              <span
                                style={{
                                  display: "block",
                                  fontSize: "var(--fs-xs)",
                                  color: "var(--ink-muted)",
                                }}
                              >
                                {displayMemo}
                              </span>
                            )}
                          </div>
                        </td>
                        <td className="register-category" style={{ minWidth: 0 }} title={offsetTooltip}>
                          <div style={{ color: "var(--ink-secondary)" }}>{primaryOffset}</div>
                          {splitSummaryNames && (
                            <div style={{ fontSize: 11, color: "var(--ink-muted)" }}>
                              {splitSummaryNames}
                            </div>
                          )}
                        </td>
                        <td
                          className={`align-right money num register-amount${isInflow ? " money-pos" : ""}`}
                          style={{
                            whiteSpace: "nowrap",
                            fontWeight: 500,
                            fontVariantNumeric: "tabular-nums",
                          }}
                        >
                          {formatSignedMoney(delta)}
                        </td>
                        <td
                          className="align-right money num register-balance"
                          style={{
                            whiteSpace: "nowrap",
                            fontWeight: 400,
                            color: "var(--ink-secondary)",
                            fontVariantNumeric: "tabular-nums",
                          }}
                        >
                          {entry.running_balance !== undefined
                            ? formatMoney(entry.running_balance)
                            : "—"}
                        </td>
                        <td className="align-right register-status" onClick={(e) => e.stopPropagation()}>
                          <div style={{ display: "inline-flex", alignItems: "center", justifyContent: "flex-end", gap: 4 }}>
                            {entry.is_reversed ? (
                              <span style={{ fontSize: 11, color: "var(--ink-faint)" }}>Void</span>
                            ) : cleared ? (
                              <span className="ledger-cleared" title={entry.cleared_on ? "Cleared by " + formatShortDate(entry.cleared_on, true) : "Cleared"}>
                                <Check size={13} />
                              </span>
                            ) : null}
                            {sample ? (
                              <button className="btn-link" aria-label={`Inspect ${rowPayee}`} onClick={() => inspectRegisterEntry(entry)}>View</button>
                            ) : !entry.is_reversed && !entry.reverses_entry_id ? (
                              <RowActionMenu
                                menuLabel={`Actions for ${rowPayee}`}
                                overflow={[
                                  ...(matchedCheck ? printing.printOptions(matchedCheck, entry.id) : []),
                                  {
                                    label: "Inspect lines",
                                    dividerBefore: Boolean(matchedCheck),
                                    onClick: () => inspectRegisterEntry(entry),
                                  },
                                  ...(!cleared && !matchedCheck?.cleared && !matchedCheck?.voided ? [{
                                    label: matchedCheck
                                      ? voidingEntryId === entry.id ? "Voiding…" : "Void check"
                                      : voidingEntryId === entry.id ? "Reversing…" : "Reverse entry",
                                    tone: "danger" as const,
                                    dividerBefore: true,
                                    disabled: voidingEntryId === entry.id || !caps.can_post_journal,
                                    onClick: () => openVoidOrReverseConfirm(entry),
                                    testId: `checkbook-void-btn-${entry.id}`,
                                  }] : []),
                                ]}
                              />
                            ) : null}
                          </div>
                        </td>
                      </tr>
                    );
                  })
                )}
              </tbody>
            </table>
          </div>

          <div className="table-footer" style={{ padding: "8px 2px 2px" }}>
            <div style={{ display: "flex", alignItems: "center", gap: 10, flexWrap: "wrap" }}>
              <span className="num" data-testid="checkbook-tx-count">
                {registerModel.total > registerModel.entries.length
                  ? `${filteredRegisterEntries.length} of ${countOf(registerModel.total, "transaction")}`
                  : countOf(filteredRegisterEntries.length, "transaction")}
              </span>
              {!hasVisibleOpeningRow && (
                <>
                  <span>·</span>
                  <span data-testid="checkbook-opening-balance">
                    Starting balance{" "}
                    <strong
                      className="money num"
                      style={{ fontWeight: 550, color: "var(--ink-secondary)" }}
                    >
                      {formatMoney(registerModel.opening)}
                    </strong>
                  </span>
                </>
              )}
            </div>
            {liveAuthenticated && registerModel.entries.length < registerModel.total && (
              <button
                type="button"
                className="btn"
                disabled={loadingMoreReg}
                onClick={() => void handleLoadMoreRegister()}
                data-testid="checkbook-load-more-btn"
              >
                {loadingMoreReg
                  ? "Loading more…"
                  : `Load more (${registerModel.total - registerModel.entries.length} remaining)`}
              </button>
            )}
          </div>
        </div>
      )}

      {/* ===================================================================
       * SCREEN 2: PAPER STATEMENT RECONCILE
       * =================================================================== */}
      {activeTab === "paper" && registerAccountCode && (
        <PaperReconcilePanel
          key={`paper:${activeTenant}:${registerAccountCode}`}
          accountCode={registerAccountCode}
          accountName={registerAccountMeta?.name ?? `Account ${registerAccountCode}`}
          isLiabilityAccount={isLiabilityRegister}
        />
      )}

      {/* ===================================================================
       * SCREEN 3: CHECKS & BATCH PRINT (Pre-Printed vs Blank Stock PDFs)
       * =================================================================== */}
      {activeTab === "checks" && (
        <div
          style={{ display: "flex", flexDirection: "column", gap: 10 }}
          data-testid="checks-batch-print-view"
        >
          <div className="filter-bar">
            <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
              <label style={{ fontSize: 12, color: "var(--ink-muted)" }} htmlFor="batch-check-stock-select">
                Check stock
              </label>
              <select
                id="batch-check-stock-select"
                className="select"
                style={{ width: "auto", minWidth: 210 }}
                value={batchCheckStock}
                onChange={(e) =>
                  setBatchCheckStock(e.target.value === "preprinted" ? "preprinted" : "blank")
                }
                data-testid="batch-check-stock-select"
              >
                <option value="preprinted">Pre-printed checks</option>
                <option value="blank">Blank check paper</option>
              </select>
              <label style={{ display: "inline-flex", alignItems: "center", gap: 4, fontSize: 12, color: "var(--ink-muted)" }}>
                <span>X (mm)</span>
                <input
                  type="number"
                  step="0.5"
                  min="-25"
                  max="25"
                  className="input num"
                  style={{ width: 64, height: 28, padding: "2px 6px", fontSize: 12 }}
                  value={checkOffsetX}
                  onChange={(e) => {
                    setCheckOffsetX(e.target.value);
                    try {
                      localStorage.setItem("bomcad.checkOffsetX", e.target.value);
                    } catch {
                      // ignore
                    }
                  }}
                  aria-label="Check print horizontal offset (mm)"
                  data-testid="check-offset-x-input"
                />
              </label>
              <label style={{ display: "inline-flex", alignItems: "center", gap: 4, fontSize: 12, color: "var(--ink-muted)" }}>
                <span>Y (mm)</span>
                <input
                  type="number"
                  step="0.5"
                  min="-25"
                  max="25"
                  className="input num"
                  style={{ width: 64, height: 28, padding: "2px 6px", fontSize: 12 }}
                  value={checkOffsetY}
                  onChange={(e) => {
                    setCheckOffsetY(e.target.value);
                    try {
                      localStorage.setItem("bomcad.checkOffsetY", e.target.value);
                    } catch {
                      // ignore
                    }
                  }}
                  aria-label="Check print vertical offset (mm)"
                  data-testid="check-offset-y-input"
                />
              </label>
              <button
                type="button"
                className="btn"
                disabled={printingAlignmentTest}
                onClick={() => void handleAlignmentTestPrint()}
                data-testid="check-alignment-test-btn"
              >
                <Printer size={12} />
                <span>{printingAlignmentTest ? "Building…" : "Alignment test"}</span>
              </button>
              <button
                type="button"
                className="btn"
                onClick={() => setSelectedCheckIds(queuedChecks.map((c) => c.check_id))}
                disabled={queuedChecks.length === 0}
                data-testid="batch-select-unprinted-btn"
              >
                Select queued ({queuedChecks.length})
              </button>
              {selectedChecks.length > 0 && (
                <button
                  type="button"
                  className="btn btn-ghost"
                  onClick={() => setSelectedCheckIds([])}
                >
                  Clear ({selectedChecks.length})
                </button>
              )}
            </div>
            <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
              <button
                type="button"
                className="btn btn-primary"
                disabled={printing.busy || selectedChecks.length === 0}
                onClick={() => void printing.batch(selectedChecks)}
                data-testid="batch-print-checks-btn"
              >
                <Printer size={13} />
                <span>
                  {printing.busy
                    ? "Generating PDF…"
                    : `Print selected (${selectedChecks.length})`}
                </span>
              </button>
            </div>
          </div>

          <div className="card" style={{ padding: 0, overflow: "hidden" }}>
            <div className="table-wrap">
              <table className="data-table stack-on-phone">
                <thead>
                  <tr>
                    <th style={{ width: 34 }}>
                      <input
                        type="checkbox"
                        aria-label="Select all queued checks"
                        disabled={queuedChecks.length === 0}
                        checked={queuedChecks.length > 0 && queuedChecks.length === selectedChecks.length}
                        onChange={e => setSelectedCheckIds(e.target.checked ? queuedChecks.map(c => c.check_id) : [])}
                      />
                    </th>
                    <th style={{ width: 92 }}>Date</th>
                    <th style={{ width: 90 }}>Check #</th>
                    <th>Payee &amp; Memo</th>
                    <th style={{ width: 96 }}>Bank</th>
                    <th className="align-right" style={{ width: 112 }}>
                      Amount
                    </th>
                    <th style={{ width: 108 }}>Status</th>
                    <th className="align-right" style={{ width: 120 }}>
                      Actions
                    </th>
                  </tr>
                </thead>
                <tbody>
                  {accountChecks.length === 0 ? (
                    <tr>
                      <td colSpan={8} style={{ textAlign: "center", color: "var(--ink-muted)", padding: 24 }}>
                        No checks recorded yet for {registerAccountCode}.
                      </td>
                    </tr>
                  ) : (
                    accountChecks.map((chk) => {
                      const checked = chk.queued && selection.includes(chk.check_id);
                      return (
                        <tr key={chk.check_id}>
                          <td className="inline-on-phone lead-on-phone">
                            {chk.queued && <input
                              type="checkbox"
                              checked={checked}
                              aria-label={`Select check ${chk.check_number}`}
                              data-testid={`batch-check-select-${chk.check_id}`}
                              onChange={(e) => {
                                if (e.target.checked) {
                                  setSelectedCheckIds((prev) =>
                                    Array.from(new Set([...prev, chk.check_id])),
                                  );
                                } else {
                                  setSelectedCheckIds((prev) =>
                                    prev.filter((id) => id !== chk.check_id),
                                  );
                                }
                              }}
                            />}
                          </td>
                          <td className="date-cell num" title={chk.date} data-label="Date">
                            {formatShortDate(chk.date, checksIncludeYear)}
                          </td>
                          <td className="num" data-label="Check" style={{ fontWeight: 550 }}>
                            {chk.check_number}
                          </td>
                          <td className="lead-on-phone inline-on-phone">
                            <div className="payee-cell">
                              <span className="payee-name">{chk.payee_name}</span>
                              {chk.memo && chk.memo !== chk.payee_name && (
                                <span className="payee-memo">{chk.memo}</span>
                              )}
                            </div>
                          </td>
                          <td className="num" data-label="Bank">{chk.bank_account_code}</td>
                          <td className="align-right money" data-label="Amount">{formatMoney(chk.amount)}</td>
                          <td data-label="Status">
                            <CheckStatus check={chk} />
                          </td>
                          <td className="align-right row-actions">
                            {printing.actions(chk, () => openVoidCheckConfirm(chk), voidingEntryId === chk.check_id)}
                          </td>
                        </tr>
                      );
                    })
                  )}
                </tbody>
              </table>
            </div>
          </div>
        </div>
      )}

      {liveAuthenticated && activeAccountCode && activeAccountCode !== "ALL" && (
        <FeedReconciliation
          key={`feed:${activeTenant}:${activeAccountCode}`}
          accountCode={activeAccountCode}
          accountName={registerAccountMeta?.name ?? activeAccountCode}
          showSummary={activeTab === "feed"}
          open={reconcileDrawerOpen}
          setOpen={setReconcileDrawerOpen}
          refresh={invalidateBankingQueries}
        />
      )}

      {activeTab === "feed" && (
        <>
          {liveAuthenticated && statementsQuery.error && (
            <LoadErrorBanner
              what="the bank feed"
              error={statementsQuery.error}
              testId="banking-error-banner"
              onRetry={() => void statementsQuery.refetch()}
            />
          )}

          <div className="card">
            <div className="card-header">
              <h2 className="card-title">
                <Landmark size={14} />
                <span>
                  {sample ? `${selectedAccountMeta?.name ?? activeAccountCode} statement · ${formatShortDate(sample.bankFeed.statementDate, true)}` : activeAccountCode === "ALL"
                    ? "Bank, Credit Card & LOC Feed (1100 · 2050 · 2310 · 2510)"
                    : `Statement Feed — ${activeAccountCode}${selectedAccountMeta ? ` ${selectedAccountMeta.name}` : ""}`}
                </span>
              </h2>
              <div style={{ display: "flex", gap: 6, alignItems: "center" }}>
                {liveAuthenticated && undepositedReceipts.length > 0 && (
                  <span className="cell-muted">{countOf(undepositedReceipts.length, "payment")} waiting to deposit</span>
                )}
              </div>
            </div>
            <DataTable
              data={lines}
              columns={columns}
              getRowId={(r) => r.id}
              selectedId={selectedId}
              onSelectRow={inspectFeedLine}
              searchPlaceholder="Search bank transactions…"
            />
          </div>
        </>
      )}

      {/* Checkbook Quick Action Modals */}
      {printing.dialog}
      <CheckbookWriteCheckModal
        samplePeriod={sample?.report.cash}
        onPrint={printing.print}
        open={writeCheckOpen}
        onClose={() => setWriteCheckOpen(false)}
        defaultBankAccount={registerAccountCode}
        bankAccounts={reconcilableAccounts}
        allAccounts={allCoaAccounts}
        onPreviewPosted={handlePreviewRegisterPosted}
      />
      <CheckbookRecordDepositModal
        samplePeriod={sample?.report.cash}
        open={recordDepositOpen}
        onClose={() => setRecordDepositOpen(false)}
        defaultBankAccount={registerAccountCode}
        bankAccounts={reconcilableAccounts}
        allAccounts={allCoaAccounts}
        onPreviewPosted={handlePreviewRegisterPosted}
      />
      <CheckbookTransferModal
        open={transferOpen}
        onClose={() => setTransferOpen(false)}
        defaultFromAccount={registerAccountCode}
        bankAccounts={reconcilableAccounts}
        allAccounts={allCoaAccounts}
        onPreviewPosted={handlePreviewRegisterPosted}
      />
      <OpeningBalancesModal
        open={openingBalOpen}
        onClose={() => setOpeningBalOpen(false)}
        accounts={allCoaAccounts}
      />
      <VoidCheckConfirmModal
        target={voidConfirmTarget}
        onClose={() => setVoidConfirmTarget(null)}
      />

      {/* Live Match Modal -> books.statements.match { line_id, journal_entry_id } */}
      <DrawerModal
        open={Boolean(matchModalLine)}
        onClose={() => setMatchModalLine(null)}
        title="Match to a checkbook entry"
        subtitle={
          matchModalLine
            ? `${matchModalLine.date} · ${matchModalLine.payee} (${formatMoney(matchModalLine.amount)})`
            : undefined
        }
        variant="modal"
        width="md"
        testId="banking-match-modal"
        footer={
          <>
            <button type="button" className="btn" onClick={() => setMatchModalLine(null)}>
              Cancel
            </button>
            {matchModalLine && !matchModalLine.suggestedMatches.length ? (
              <button type="button" className="btn btn-primary" disabled={!caps.can_post_journal}
                onClick={() => { setMatchModalLine(null); openCreateAndMatchDrawer(matchModalLine); }}>
                Categorize
              </button>
            ) : (
              <button type="button" className="btn btn-primary"
                disabled={submitting || !matchJournalId || !caps.can_post_journal}
                onClick={() => void handleConfirmMatch()} data-testid="banking-match-confirm-btn">
                {submitting ? "Matching…" : "Confirm Match"}
              </button>
            )}
          </>
        }
      >
        {matchModalLine && (matchModalLine.suggestedMatches.length ? (
          <div role="radiogroup" aria-label="Entries with the same amount">
            {matchModalLine.suggestedMatches.map((candidate) => {
              const ref = formatCheckbookRef(candidate.reference);
              return (
                <label key={candidate.journal_entry_id} style={{ display: "flex", alignItems: "center", gap: 10,
                  borderBottom: "1px solid var(--line-subtle)", padding: "10px 0", cursor: "pointer" }}>
                  <input type="radio" name="banking-match" checked={matchJournalId === candidate.journal_entry_id}
                    onChange={() => setMatchJournalId(candidate.journal_entry_id)} />
                  <span style={{ flex: 1, minWidth: 0, overflowWrap: "anywhere" }}>
                    <strong>{cleanCheckbookText(candidate.memo) || (ref === "—" ? "Posted entry" : ref)}</strong>
                    <span className="cell-muted" style={{ display: "block" }}>
                      {formatShortDate(candidate.posting_date, true)}{ref === "—" ? "" : " · " + ref} · {candidate.reason}
                    </span>
                  </span>
                  <span className="money">{formatMoney(candidate.signed_account_impact)}</span>
                </label>
              );
            })}
          </div>
        ) : (
          <p>No unmatched entry for {formatMoney(matchModalLine.amount)} in {selectedAccountMeta?.name ?? "this account"}.
            If it’s missing from the checkbook, choose a category to record it.</p>
        ))}
      </DrawerModal>

      {/* Live Split & Match Modal -> books.statements.split_and_match { line_id, splits: [...] } */}
      <DrawerModal
        open={Boolean(splitModalLine)}
        onClose={() => setSplitModalLine(null)}
        title="Split & Match Statement Line"
        subtitle={
          splitModalLine
            ? `${splitModalLine.date} · ${splitModalLine.payee} · Target ${formatMoney(splitTargetAmt)}`
            : undefined
        }
        variant="modal"
        width="lg"
        testId="banking-split-modal"
        footer={
          <>
            <button type="button" className="btn" onClick={() => setSplitModalLine(null)}>
              Cancel
            </button>
            <button
              type="button"
              className="btn btn-primary"
              disabled={submitting || Math.abs(splitRemaining) >= 0.01}
              onClick={() => void handleConfirmSplit()}
              data-testid="banking-split-confirm-btn"
            >
              {submitting ? "Posting Split…" : "Post Split & Match"}
            </button>
          </>
        }
      >
        {splitModalLine && (
          <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
            <datalist id="banking-split-coa-options">
              {allCoaAccounts
                .filter((a) => a.code !== splitModalLine.account)
                .map((a) => (
                  <option key={a.code} value={a.code}>
                    {a.code} — {a.name}
                  </option>
                ))}
            </datalist>

            <div className="field">
              <label htmlFor="banking-split-memo">Journal Memo</label>
              <input
                id="banking-split-memo"
                className="input"
                value={splitMemo}
                onChange={(e) => setSplitMemo(e.target.value)}
              />
            </div>

            <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
              {splitRows.map((row, idx) => (
                <div
                  key={row.id}
                  style={{
                    display: "grid",
                    gridTemplateColumns: "repeat(auto-fit, minmax(110px, 1fr))",
                    gap: 8,
                    alignItems: "end",
                  }}
                >
                  <div className="field">
                    <label htmlFor={`split-acct-${idx}`}>GL Account</label>
                    <input
                      id={`split-acct-${idx}`}
                      list="banking-split-coa-options"
                      className="input mono"
                      placeholder="e.g. 6320"
                      value={row.account_code}
                      onChange={(e) =>
                        setSplitRows((prev) =>
                          prev.map((r) => (r.id === row.id ? { ...r, account_code: e.target.value } : r)),
                        )
                      }
                    />
                  </div>
                  <div className="field">
                    <label htmlFor={`split-amt-${idx}`}>Amount ($)</label>
                    <input
                      id={`split-amt-${idx}`}
                      className="input mono num"
                      value={row.amount}
                      onChange={(e) =>
                        setSplitRows((prev) =>
                          prev.map((r) => (r.id === row.id ? { ...r, amount: e.target.value } : r)),
                        )
                      }
                    />
                  </div>
                  <div className="field">
                    <label htmlFor={`split-memo-${idx}`}>Line Memo</label>
                    <input
                      id={`split-memo-${idx}`}
                      className="input"
                      value={row.memo}
                      onChange={(e) =>
                        setSplitRows((prev) =>
                          prev.map((r) => (r.id === row.id ? { ...r, memo: e.target.value } : r)),
                        )
                      }
                    />
                  </div>
                  <button
                    type="button"
                    className="btn btn-icon btn-ghost"
                    aria-label="Remove split line"
                    disabled={splitRows.length <= 1}
                    onClick={() => setSplitRows((prev) => prev.filter((r) => r.id !== row.id))}
                  >
                    <Trash2 size={14} />
                  </button>
                </div>
              ))}
            </div>

            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
              <button
                type="button"
                className="btn"
                onClick={() =>
                  setSplitRows((prev) => [
                    ...prev,
                    {
                      id: `split-${Date.now()}-${prev.length + 1}`,
                      account_code: "",
                      amount: Math.max(0, splitRemaining).toFixed(2),
                      memo: "",
                    },
                  ])
                }
              >
                <Plus size={13} />
                <span>Add Split Line</span>
              </button>
              <span className={`num ${Math.abs(splitRemaining) < 0.01 ? "cell-muted" : "money-neg"}`}>
                {formatMoney(splitCurrentSum)} of {formatMoney(splitTargetAmt)}
                {Math.abs(splitRemaining) >= 0.01 ? ` · ${formatMoney(Math.abs(splitRemaining))} left to split` : ""}
              </span>
            </div>
          </div>
        )}
      </DrawerModal>

      {/* Live Undeposited Funds (1120) Batch Modal -> books.statements.undeposited_batch */}
      <DrawerModal
        open={Boolean(batchModalLine)}
        onClose={() => setBatchModalLine(null)}
        title="Clear Undeposited Funds (1120) Batch"
        subtitle={
          batchModalLine
            ? `${batchModalLine.date} · ${batchModalLine.payee} · Deposit ${formatMoney(batchTargetAmt)}`
            : undefined
        }
        variant="modal"
        width="md"
        testId="banking-undeposited-modal"
        footer={
          <>
            <button type="button" className="btn" onClick={() => setBatchModalLine(null)}>
              Cancel
            </button>
            <button
              type="button"
              className="btn btn-primary"
              disabled={submitting || selectedReceiptIds.length === 0}
              onClick={() => void handleConfirmUndepositedBatch()}
              data-testid="banking-undeposited-confirm-btn"
            >
              {submitting ? "Clearing Batch…" : "Clear 1120 Batch"}
            </button>
          </>
        }
      >
        {batchModalLine && (
          <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
            {undepositedReceipts.length > 0 ? (
              <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                <div style={{ fontSize: "var(--text-xs)", fontWeight: 600, color: "var(--text-secondary)" }}>
                  Payments waiting in Undeposited Funds ({undepositedReceipts.length})
                </div>
                {undepositedReceipts.map((rec) => {
                  const checked = selectedReceiptIds.includes(rec.journal_entry_id);
                  return (
                    <label
                      key={rec.journal_entry_id}
                      style={{
                        display: "flex",
                        alignItems: "center",
                        justifyContent: "space-between",
                        gap: 8,
                        padding: "7px 10px",
                        border: "1px solid var(--border-hairline)",
                        borderRadius: "var(--radius-sm)",
                        background: checked ? "var(--accent-subtle)" : "var(--bg-card)",
                        cursor: "pointer",
                      }}
                    >
                      <span style={{ display: "flex", alignItems: "center", gap: 8 }}>
                        <input
                          type="checkbox"
                          checked={checked}
                          onChange={(e) => {
                            if (e.target.checked) {
                              setSelectedReceiptIds((prev) => [...prev, rec.journal_entry_id]);
                            } else {
                              setSelectedReceiptIds((prev) =>
                                prev.filter((id) => id !== rec.journal_entry_id),
                              );
                            }
                          }}
                        />
                        <span>
                          <span style={{ fontWeight: 600 }}>{rec.memo || rec.reference || "Customer payment"}</span>
                          <span style={{ display: "block", fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                            {formatShortDate(rec.posting_date, true)}
                          </span>
                        </span>
                      </span>
                      <span className="money" style={{ fontWeight: 700 }}>
                        {formatMoney(rec.amount)}
                      </span>
                    </label>
                  );
                })}
                <div style={{ display: "flex", justifyContent: "flex-end" }}>
                  <span
                    className={`num ${Math.abs(batchSelectedSum - batchTargetAmt) < 0.01 ? "cell-muted" : "money-neg"}`}
                  >
                    {formatMoney(batchSelectedSum)} chosen of the {formatMoney(batchTargetAmt)} deposit
                  </span>
                </div>
              </div>
            ) : (
              <div className="banner banner-info">
                No customer payments are waiting in Undeposited Funds.
              </div>
            )}
          </div>
        )}
      </DrawerModal>

      {/* Create & Match (Categorize) Drawer -> books.statements.create_and_match */}
      <DrawerModal
        open={Boolean(createMatchLine)}
        onClose={() => setCreateMatchLine(null)}
        title="Categorize bank transaction"
        subtitle={
          createMatchLine
            ? `${createMatchLine.date} · ${createMatchLine.payee} (${formatMoney(createMatchLine.amount)})`
            : undefined
        }
        width="md"
        testId="banking-create-match-drawer"
        footer={
          <>
            <button type="button" className="btn" onClick={() => setCreateMatchLine(null)}>
              Cancel
            </button>
            <button
              type="submit"
              form="banking-create-match-form"
              className="btn btn-primary"
              disabled={submitting || !createMatchCategory.trim()}
              data-testid="banking-create-match-confirm-btn"
            >
              {submitting ? "Posting…" : "Post & Match Transaction"}
            </button>
          </>
        }
      >
        {createMatchLine && (
          <form
            id="banking-create-match-form"
            onSubmit={(e) => void handleConfirmCreateAndMatch(e)}
            style={{ display: "flex", flexDirection: "column", gap: 12 }}
          >
            <div className="field">
              <label htmlFor="cat-gl-acct">Category</label>
              <AccountSearchSelect id="cat-gl-acct" value={createMatchCategory} onChange={setCreateMatchCategory}
                accounts={allCoaAccounts.filter(a => a.code !== createMatchLine.account)} required />
            </div>
            <div className="field">
              <label htmlFor="cat-memo">Memo</label>
              <input
                id="cat-memo"
                className="input"
                value={createMatchMemo}
                onChange={(e) => setCreateMatchMemo(e.target.value)}
              />
            </div>
            <label style={{ display: "flex", alignItems: "center", gap: 8 }}>
              <input
                type="checkbox"
                checked={saveAsPayeeRule}
                onChange={(e) => setSaveAsPayeeRule(e.target.checked)}
              />
              <span>Save Payee Auto-Rule for &quot;{createMatchLine.payee}&quot;</span>
            </label>
          </form>
        )}
      </DrawerModal>

      {/* Payee Auto-Rules Drawer */}
      <DrawerModal
        open={rulesDrawerOpen}
        onClose={() => setRulesDrawerOpen(false)}
        title="Payee Auto-Categorization Rules"
        subtitle="Automatically assigns recurring statement payees to your chart of accounts."
        width="lg"
        testId="banking-rules-drawer"
      >
        <div style={{ display: "flex", flexDirection: "column", gap: 14 }}>
          <form
            onSubmit={(e) => void handleAddPayeeRule(e)}
            style={{ display: "flex", flexDirection: "column", gap: 10 }}
          >
            <div className="form-grid">
              <div className="field">
                <label htmlFor="rule-pattern">Payee Text Pattern</label>
                <input
                  id="rule-pattern"
                  className="input"
                  placeholder="e.g. QUIKTRIP / SITEONE / FRONTIER COOP"
                  value={rulePattern}
                  onChange={(e) => setRulePattern(e.target.value)}
                  required
                />
              </div>
              <div className="field">
                <label htmlFor="rule-kind">Match Mode</label>
                <select
                  id="rule-kind"
                  className="select"
                  value={ruleMatchKind}
                  onChange={(e) =>
                    setRuleMatchKind(e.target.value === "regex" ? "regex" : "contains")
                  }
                >
                  <option value="contains">Contains (Case-Insensitive)</option>
                  <option value="regex">Regex</option>
                </select>
              </div>
              <div className="field">
                <label htmlFor="rule-acct">Target GL Account</label>
                <input
                  id="rule-acct"
                  className="input mono"
                  placeholder="e.g. 6400"
                  value={ruleTargetAcct}
                  onChange={(e) => setRuleTargetAcct(e.target.value)}
                  required
                />
              </div>
              <div className="field">
                <label htmlFor="rule-memo">Memo Template (Optional)</label>
                <input
                  id="rule-memo"
                  className="input"
                  value={ruleMemoTemplate}
                  onChange={(e) => setRuleMemoTemplate(e.target.value)}
                />
              </div>
            </div>
            <div>
              <button type="submit" className="btn btn-primary" disabled={submitting}>
                <Plus size={12} />
                <span>{submitting ? "Saving…" : "Save Payee Rule"}</span>
              </button>
            </div>
          </form>

          <div className="table-wrap">
            <table className="data-table">
              <thead>
                <tr>
                  <th>Pattern</th>
                  <th>Mode</th>
                  <th>Target GL</th>
                  <th>Account Scope</th>
                </tr>
              </thead>
              <tbody>
                {payeeRules.length === 0 ? (
                  <tr>
                    <td colSpan={4} style={{ textAlign: "center", color: "var(--text-muted)", padding: 14 }}>
                      No payee rules configured yet.
                    </td>
                  </tr>
                ) : (
                  payeeRules.map((r) => (
                    <tr key={r.rule_id}>
                      <td style={{ fontWeight: 600 }}>{r.pattern}</td>
                      <td className="mono">{r.match_kind}</td>
                      <td className="mono">{r.target_account}</td>
                      <td className="mono">{r.account_code_filter || "All"}</td>
                    </tr>
                  ))
                )}
              </tbody>
            </table>
          </div>
        </div>
      </DrawerModal>
    </>
  );
}
