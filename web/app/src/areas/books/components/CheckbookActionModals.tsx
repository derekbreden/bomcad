import React, { useEffect, useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { bomcadApi } from "../../../api/client";
import { DrawerModal } from "../../../components/DrawerModal";
import { formatMoney, parseDecimal, todayIsoDate } from "../../../lib/format";
import { useAppState } from "../../../state/AppStateContext";
import type { JournalEntryView } from "../../../types/domain";

export interface CheckbookAccountOption {
  code: string;
  name: string;
  role: string;
  accountType: string;
  balance: string;
  active: boolean;
}

export const PREVIEW_CHECKBOOK_ENTRIES: Record<string, JournalEntryView[]> = {
  "1100": [
    {
      id: "JE-CHK-1042",
      date: "2026-05-15",
      description: "Frontier Ag Co-op — Spring Seed & Fertilizer",
      reference: "CHK #1042",
      is_reversed: false,
      total_debit: "4820.00",
      total_credit: "4820.00",
      account_delta: "-4820.00",
      running_balance: "148250.00",
      lines: [
        { account: "5110", account_name: "Seed & Fertilizer", debit: "4820.00", credit: "0.00", memo: "Spring hybrid seed" },
        { account: "1100", account_name: "Operating Checking", debit: "0.00", credit: "4820.00", memo: "Check #1042" },
      ],
    },
    {
      id: "JE-DEP-514",
      date: "2026-05-14",
      description: "Mobile Check Deposit Batch — 4 Customer Payments",
      reference: "DEP-0514",
      is_reversed: false,
      total_debit: "6420.00",
      total_credit: "6420.00",
      account_delta: "6420.00",
      running_balance: "153070.00",
      lines: [
        { account: "1100", account_name: "Operating Checking", debit: "6420.00", credit: "0.00", memo: "Deposit batch" },
        { account: "1120", account_name: "Undeposited Funds", debit: "0.00", credit: "6420.00", memo: "Cleared 4 checks" },
      ],
    },
    {
      id: "JE-ACH-512",
      date: "2026-05-12",
      description: "VoltTrack Robotics ACH — Invoice Settlement",
      reference: "INV-2026-0411",
      is_reversed: false,
      total_debit: "12840.00",
      total_credit: "12840.00",
      account_delta: "12840.00",
      running_balance: "146650.00",
      lines: [
        { account: "1100", account_name: "Operating Checking", debit: "12840.00", credit: "0.00", memo: "ACH settlement" },
        { account: "1200", account_name: "Accounts Receivable", debit: "0.00", credit: "12840.00", memo: "INV-2026-0411" },
      ],
    },
    {
      id: "JE-FUEL-510",
      date: "2026-05-10",
      description: "Casey's Fleet Fuel — Off-Road Diesel & Crew Trucks",
      reference: "DEBIT-0510",
      is_reversed: false,
      total_debit: "512.40",
      total_credit: "512.40",
      account_delta: "-512.40",
      running_balance: "133810.00",
      lines: [
        { account: "6400", account_name: "Fuel & Oil", debit: "312.40", credit: "0.00", memo: "Off-road diesel" },
        { account: "6320", account_name: "Shop & Fleet Supplies", debit: "200.00", credit: "0.00", memo: "Truck DEF & oil" },
        { account: "1100", account_name: "Operating Checking", debit: "0.00", credit: "512.40", memo: "Fleet card debit" },
      ],
    },
    {
      id: "JE-XFER-505",
      date: "2026-05-05",
      description: "Transfer to Reserve Savings Account",
      reference: "XFER-0505",
      is_reversed: false,
      total_debit: "10000.00",
      total_credit: "10000.00",
      account_delta: "-10000.00",
      running_balance: "134322.40",
      lines: [
        { account: "1110", account_name: "Reserve / Savings", debit: "10000.00", credit: "0.00", memo: "Tax & equipment reserve" },
        { account: "1100", account_name: "Operating Checking", debit: "0.00", credit: "10000.00", memo: "Internal transfer" },
      ],
    },
  ],
  "1110": [
    {
      id: "JE-XFER-505",
      date: "2026-05-05",
      description: "Transfer from Operating Checking",
      reference: "XFER-0505",
      is_reversed: false,
      total_debit: "10000.00",
      total_credit: "10000.00",
      account_delta: "10000.00",
      running_balance: "62000.00",
      lines: [
        { account: "1110", account_name: "Reserve / Savings", debit: "10000.00", credit: "0.00", memo: "Tax & equipment reserve" },
        { account: "1100", account_name: "Operating Checking", debit: "0.00", credit: "10000.00", memo: "Internal transfer" },
      ],
    },
  ],
  "2050": [
    {
      id: "JE-CC-513",
      date: "2026-05-13",
      description: "Home Depot #4102 — Shop Shelving & Supplies",
      reference: "CARD-4102",
      is_reversed: false,
      total_debit: "684.50",
      total_credit: "684.50",
      account_delta: "684.50",
      running_balance: "1626.68",
      lines: [
        { account: "6320", account_name: "Office & Shop Supplies", debit: "684.50", credit: "0.00", memo: "Shelving & mulch" },
        { account: "2050", account_name: "Business Credit Card", debit: "0.00", credit: "684.50", memo: "Card charge" },
      ],
    },
    {
      id: "JE-CC-511",
      date: "2026-05-11",
      description: "McMaster-Carr — Hardware & Fasteners",
      reference: "CARD-511",
      is_reversed: false,
      total_debit: "942.18",
      total_credit: "942.18",
      account_delta: "942.18",
      running_balance: "942.18",
      lines: [
        { account: "6320", account_name: "Office & Shop Supplies", debit: "942.18", credit: "0.00", memo: "Replacement hardware" },
        { account: "2050", account_name: "Business Credit Card", debit: "0.00", credit: "942.18", memo: "Card charge" },
      ],
    },
  ],
};

function defaultExpenseAccount(accounts: CheckbookAccountOption[], excludeCode: string): string {
  return (
    accounts.find(
      (a) =>
        a.code !== excludeCode &&
        (a.accountType.toLowerCase().includes("expense") || a.code.startsWith("6") || a.code.startsWith("5")),
    )?.code ?? "6320"
  );
}

function defaultRevenueAccount(accounts: CheckbookAccountOption[], excludeCode: string): string {
  return (
    accounts.find(
      (a) =>
        a.code !== excludeCode &&
        (a.accountType.toLowerCase().includes("revenue") || a.code.startsWith("4")),
    )?.code ?? "4000"
  );
}

export interface CheckbookWriteCheckModalProps {
  open: boolean;
  onClose: () => void;
  defaultBankAccount: string;
  bankAccounts: CheckbookAccountOption[];
  allAccounts: CheckbookAccountOption[];
  onPreviewPosted?: (accountCode: string, entry: JournalEntryView) => void;
}

export function CheckbookWriteCheckModal({
  open,
  onClose,
  defaultBankAccount,
  bankAccounts,
  allAccounts,
  onPreviewPosted,
}: CheckbookWriteCheckModalProps) {
  const { activeTenant, isLiveServerConnected, liveAuthenticated, pushToast, reportApiError } =
    useAppState();
  const queryClient = useQueryClient();

  const [bankAccount, setBankAccount] = useState(defaultBankAccount || "1100");
  const [checkNumber, setCheckNumber] = useState("");
  const [date, setDate] = useState(todayIsoDate);
  const [payeeName, setPayeeName] = useState("");
  const [categoryAccount, setCategoryAccount] = useState("6320");
  const [amount, setAmount] = useState("");
  const [memo, setMemo] = useState("");
  const [submitting, setSubmitting] = useState(false);

  const nextNumQuery = useQuery({
    queryKey: ["books-checks-next-number", activeTenant, bankAccount],
    queryFn: () =>
      bomcadApi.booksOp<{ next_check_number?: string }>(activeTenant, "books.checks.next_number", {
        bank_account_code: bankAccount,
      }),
    enabled: open && liveAuthenticated,
    retry: false,
  });

  useEffect(() => {
    if (!open) return;
    const resolvedBank =
      bankAccounts.some((b) => b.code === defaultBankAccount && b.role !== "credit_card")
        ? defaultBankAccount
        : bankAccounts.find((b) => b.code === "1100")?.code ?? defaultBankAccount ?? "1100";
    setBankAccount(resolvedBank);
    setDate(todayIsoDate());
    setPayeeName("");
    setAmount("");
    setMemo("");
    setCategoryAccount(defaultExpenseAccount(allAccounts, resolvedBank));
  }, [open, defaultBankAccount, bankAccounts, allAccounts]);

  useEffect(() => {
    if (open && nextNumQuery.data?.next_check_number) {
      setCheckNumber(String(nextNumQuery.data.next_check_number));
    } else if (open && !isLiveServerConnected && !checkNumber) {
      setCheckNumber("1043");
    }
  }, [open, nextNumQuery.data, isLiveServerConnected]);

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    const amtNum = parseDecimal(amount);
    if (!payeeName.trim()) {
      pushToast({ tone: "warn", title: "Enter a payee name" });
      return;
    }
    if (amtNum <= 0) {
      pushToast({ tone: "warn", title: "Check amount must be greater than $0.00" });
      return;
    }
    const catCode = categoryAccount.trim() || "6320";

    if (!isLiveServerConnected) {
      const catName = allAccounts.find((a) => a.code === catCode)?.name ?? `Account ${catCode}`;
      const bankName = bankAccounts.find((a) => a.code === bankAccount)?.name ?? `Account ${bankAccount}`;
      const numLabel = checkNumber.trim() || "1043";
      onPreviewPosted?.(bankAccount, {
        id: `JE-CHK-${Date.now().toString().slice(-5)}`,
        date,
        description: `${payeeName.trim()}${memo.trim() ? ` — ${memo.trim()}` : ""}`,
        reference: `CHK #${numLabel}`,
        is_reversed: false,
        total_debit: amtNum.toFixed(2),
        total_credit: amtNum.toFixed(2),
        account_delta: (-amtNum).toFixed(2),
        running_balance: "0.00",
        lines: [
          { account: catCode, account_name: catName, debit: amtNum.toFixed(2), credit: "0.00", memo: memo.trim() || payeeName.trim() },
          { account: bankAccount, account_name: bankName, debit: "0.00", credit: amtNum.toFixed(2), memo: `Check #${numLabel}` },
        ],
      });
      pushToast({
        tone: "ok",
        title: `Recorded Check #${numLabel} to ${payeeName.trim()} (${formatMoney(amtNum)})`,
        detail: "Added to preview register.",
      });
      onClose();
      return;
    }

    setSubmitting(true);
    try {
      const res = await bomcadApi.booksOp<{ check_number?: string }>(
        activeTenant,
        "books.checks.write",
        {
          check_number: checkNumber.trim() || undefined,
          bank_account_code: bankAccount,
          date,
          payee_name: payeeName.trim(),
          memo: memo.trim(),
          lines: [
            {
              account_code: catCode,
              amount: amtNum.toFixed(2),
              memo: memo.trim() || `Check to ${payeeName.trim()}`,
            },
          ],
        },
      );
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["finance-journal", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["books-accounts", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["books-checks", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["books-checks-next-number", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["statements", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["overview", activeTenant] }),
      ]);
      pushToast({
        tone: "ok",
        title: `Recorded Check #${String(res.check_number ?? checkNumber)} (${formatMoney(amtNum)})`,
        detail: `Paid ${payeeName.trim()} from account ${bankAccount}.`,
      });
      onClose();
    } catch (err) {
      reportApiError("Write check", err);
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <DrawerModal
      open={open}
      onClose={onClose}
      title="Write Check"
      subtitle="Records a check directly in your checkbook register and updates your running balance."
      variant="modal"
      width="md"
      testId="checkbook-write-check-drawer"
      footer={
        <>
          <button type="button" className="btn" onClick={onClose} disabled={submitting}>
            Cancel
          </button>
          <button
            type="submit"
            form="checkbook-write-check-form"
            className="btn btn-primary"
            disabled={submitting}
            data-testid="checkbook-write-check-submit"
          >
            {submitting ? "Recording…" : "Record Check"}
          </button>
        </>
      }
    >
      <form
        id="checkbook-write-check-form"
        onSubmit={(e) => void handleSubmit(e)}
        style={{ display: "flex", flexDirection: "column", gap: 10 }}
      >
        <datalist id="checkbook-check-coa">
          {allAccounts
            .filter((a) => a.code !== bankAccount)
            .map((a) => (
              <option key={a.code} value={a.code}>
                {a.code} — {a.name}
              </option>
            ))}
        </datalist>

        <div className="form-grid">
          <div className="field">
            <label htmlFor="cb-chk-bank">Bank Account</label>
            <select
              id="cb-chk-bank"
              className="select mono"
              value={bankAccount}
              onChange={(e) => setBankAccount(e.target.value)}
            >
              {bankAccounts
                .filter((a) => a.role !== "credit_card")
                .map((a) => (
                  <option key={a.code} value={a.code}>
                    {a.code} — {a.name}
                  </option>
                ))}
            </select>
          </div>
          <div className="field">
            <label htmlFor="cb-chk-num">Check #</label>
            <input
              id="cb-chk-num"
              className="input mono"
              placeholder="Auto"
              value={checkNumber}
              onChange={(e) => setCheckNumber(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="cb-chk-date">Date</label>
            <input
              id="cb-chk-date"
              type="date"
              className="input mono"
              value={date}
              onChange={(e) => setDate(e.target.value)}
              required
            />
          </div>
          <div className="field">
            <label htmlFor="cb-chk-amt">Amount ($)</label>
            <input
              id="cb-chk-amt"
              className="input mono num"
              placeholder="0.00"
              value={amount}
              onChange={(e) => setAmount(e.target.value)}
              required
            />
          </div>
        </div>

        <div className="form-grid">
          <div className="field">
            <label htmlFor="cb-chk-payee">Pay to the Order of</label>
            <input
              id="cb-chk-payee"
              className="input"
              placeholder="e.g. Frontier Co-op"
              value={payeeName}
              onChange={(e) => setPayeeName(e.target.value)}
              required
            />
          </div>
          <div className="field">
            <label htmlFor="cb-chk-cat">Expense / Category Account</label>
            <input
              id="cb-chk-cat"
              list="checkbook-check-coa"
              className="input mono"
              placeholder="e.g. 6320"
              value={categoryAccount}
              onChange={(e) => setCategoryAccount(e.target.value)}
              required
            />
          </div>
        </div>

        <div className="field">
          <label htmlFor="cb-chk-memo">Memo (Optional)</label>
          <input
            id="cb-chk-memo"
            className="input"
            placeholder="What is this check for?"
            value={memo}
            onChange={(e) => setMemo(e.target.value)}
          />
        </div>
      </form>
    </DrawerModal>
  );
}

export interface CheckbookRecordDepositModalProps {
  open: boolean;
  onClose: () => void;
  defaultBankAccount: string;
  bankAccounts: CheckbookAccountOption[];
  allAccounts: CheckbookAccountOption[];
  onPreviewPosted?: (accountCode: string, entry: JournalEntryView) => void;
}

export function CheckbookRecordDepositModal({
  open,
  onClose,
  defaultBankAccount,
  bankAccounts,
  allAccounts,
  onPreviewPosted,
}: CheckbookRecordDepositModalProps) {
  const { activeTenant, isLiveServerConnected, pushToast, reportApiError } = useAppState();
  const queryClient = useQueryClient();

  const [depositKind, setDepositKind] = useState<"direct" | "customer_retainer">("direct");
  const [bankAccount, setBankAccount] = useState(defaultBankAccount || "1100");
  const [date, setDate] = useState(todayIsoDate);
  const [amount, setAmount] = useState("");
  const [fromName, setFromName] = useState("");
  const [offsetAccount, setOffsetAccount] = useState("4000");
  const [reference, setReference] = useState("");
  const [memo, setMemo] = useState("");
  const [submitting, setSubmitting] = useState(false);

  useEffect(() => {
    if (!open) return;
    const resolvedBank =
      bankAccounts.some((b) => b.code === defaultBankAccount)
        ? defaultBankAccount
        : "1100";
    setBankAccount(resolvedBank);
    setDepositKind("direct");
    setDate(todayIsoDate());
    setAmount("");
    setFromName("");
    setReference("");
    setMemo("");
    setOffsetAccount(defaultRevenueAccount(allAccounts, resolvedBank));
  }, [open, defaultBankAccount, bankAccounts, allAccounts]);

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    const amtNum = parseDecimal(amount);
    if (amtNum <= 0) {
      pushToast({ tone: "warn", title: "Deposit amount must be greater than $0.00" });
      return;
    }

    const offsetCode = depositKind === "customer_retainer" ? "2400" : offsetAccount.trim() || "4000";
    const desc =
      memo.trim() ||
      (fromName.trim() ? `Deposit — ${fromName.trim()}` : "Bank Deposit");

    if (!isLiveServerConnected) {
      const offsetName = allAccounts.find((a) => a.code === offsetCode)?.name ?? `Account ${offsetCode}`;
      const bankName = bankAccounts.find((a) => a.code === bankAccount)?.name ?? `Account ${bankAccount}`;
      onPreviewPosted?.(bankAccount, {
        id: `JE-DEP-${Date.now().toString().slice(-5)}`,
        date,
        description: desc,
        reference: reference.trim() || "DEPOSIT",
        is_reversed: false,
        total_debit: amtNum.toFixed(2),
        total_credit: amtNum.toFixed(2),
        account_delta: amtNum.toFixed(2),
        running_balance: "0.00",
        lines: [
          { account: bankAccount, account_name: bankName, debit: amtNum.toFixed(2), credit: "0.00", memo: desc },
          { account: offsetCode, account_name: offsetName, debit: "0.00", credit: amtNum.toFixed(2), memo: desc },
        ],
      });
      pushToast({
        tone: "ok",
        title: `Recorded Deposit (${formatMoney(amtNum)})`,
        detail: "Added to preview register.",
      });
      onClose();
      return;
    }

    setSubmitting(true);
    try {
      if (depositKind === "customer_retainer") {
        const cleanCustomer = fromName.trim() || "Customer";
        const slug = cleanCustomer
          .toUpperCase()
          .replace(/[^A-Z0-9]+/g, "-")
          .replace(/^-+|-+$/g, "")
          .slice(0, 14) || "CUST";
        await bomcadApi.booksOp(activeTenant, "books.deposits.record", {
          deposit_id: `DEP-${date.replace(/-/g, "")}-${Date.now().toString().slice(-4)}`,
          date,
          customer_id: `C-${slug}`,
          customer_name: cleanCustomer,
          amount: amtNum.toFixed(2),
          deposit_account: bankAccount,
          description: desc,
        });
      } else {
        await bomcadApi.booksOp(activeTenant, "books.journal.post", {
          entry_id: `DEP-${date.replace(/-/g, "")}-${Date.now().toString().slice(-4)}`,
          date,
          reference: reference.trim() || "DEPOSIT",
          memo: desc,
          lines: [
            { account: bankAccount, debit: amtNum.toFixed(2), memo: desc },
            { account: offsetCode, credit: amtNum.toFixed(2), memo: desc },
          ],
        });
      }
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["finance-journal", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["books-accounts", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["statements", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["overview", activeTenant] }),
      ]);
      pushToast({
        tone: "ok",
        title: `Recorded Deposit (${formatMoney(amtNum)})`,
        detail: `Deposited into account ${bankAccount}.`,
      });
      onClose();
    } catch (err) {
      reportApiError("Record deposit", err);
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <DrawerModal
      open={open}
      onClose={onClose}
      title="Record Deposit"
      subtitle="Add a bank deposit, cash sale, owner contribution, or customer prepayment to your register."
      variant="modal"
      width="md"
      testId="checkbook-record-deposit-drawer"
      footer={
        <>
          <button type="button" className="btn" onClick={onClose} disabled={submitting}>
            Cancel
          </button>
          <button
            type="submit"
            form="checkbook-record-deposit-form"
            className="btn btn-primary"
            disabled={submitting}
            data-testid="checkbook-record-deposit-submit"
          >
            {submitting ? "Recording…" : "Record Deposit"}
          </button>
        </>
      }
    >
      <form
        id="checkbook-record-deposit-form"
        onSubmit={(e) => void handleSubmit(e)}
        style={{ display: "flex", flexDirection: "column", gap: 10 }}
      >
        <datalist id="checkbook-deposit-coa">
          {allAccounts
            .filter((a) => a.code !== bankAccount)
            .map((a) => (
              <option key={a.code} value={a.code}>
                {a.code} — {a.name}
              </option>
            ))}
        </datalist>

        <div className="segmented" role="group" aria-label="Deposit type" style={{ alignSelf: "flex-start" }}>
          <button
            type="button"
            className={depositKind === "direct" ? "active" : ""}
            onClick={() => setDepositKind("direct")}
          >
            Direct Deposit / Income
          </button>
          <button
            type="button"
            className={depositKind === "customer_retainer" ? "active" : ""}
            onClick={() => setDepositKind("customer_retainer")}
          >
            Customer Prepayment / Retainer
          </button>
        </div>

        <div className="form-grid">
          <div className="field">
            <label htmlFor="cb-dep-bank">Deposit Into Account</label>
            <select
              id="cb-dep-bank"
              className="select mono"
              value={bankAccount}
              onChange={(e) => setBankAccount(e.target.value)}
            >
              {bankAccounts.map((a) => (
                <option key={a.code} value={a.code}>
                  {a.code} — {a.name}
                </option>
              ))}
            </select>
          </div>
          <div className="field">
            <label htmlFor="cb-dep-date">Date</label>
            <input
              id="cb-dep-date"
              type="date"
              className="input mono"
              value={date}
              onChange={(e) => setDate(e.target.value)}
              required
            />
          </div>
          <div className="field">
            <label htmlFor="cb-dep-amt">Amount ($)</label>
            <input
              id="cb-dep-amt"
              className="input mono num"
              placeholder="0.00"
              value={amount}
              onChange={(e) => setAmount(e.target.value)}
              required
            />
          </div>
          <div className="field">
            <label htmlFor="cb-dep-from">
              {depositKind === "customer_retainer" ? "Customer Name" : "Received From"}
            </label>
            <input
              id="cb-dep-from"
              className="input"
              placeholder="e.g. Grain Elevator / Customer"
              value={fromName}
              onChange={(e) => setFromName(e.target.value)}
              required={depositKind === "customer_retainer"}
            />
          </div>
        </div>

        {depositKind === "direct" && (
          <div className="form-grid">
            <div className="field">
              <label htmlFor="cb-dep-offset">Category / Source Account</label>
              <input
                id="cb-dep-offset"
                list="checkbook-deposit-coa"
                className="input mono"
                placeholder="e.g. 4000 Revenue or 1120 Undeposited"
                value={offsetAccount}
                onChange={(e) => setOffsetAccount(e.target.value)}
                required
              />
            </div>
            <div className="field">
              <label htmlFor="cb-dep-ref">Reference / Deposit Slip #</label>
              <input
                id="cb-dep-ref"
                className="input mono"
                placeholder="e.g. DEP-102"
                value={reference}
                onChange={(e) => setReference(e.target.value)}
              />
            </div>
          </div>
        )}

        <div className="field">
          <label htmlFor="cb-dep-memo">Description / Memo</label>
          <input
            id="cb-dep-memo"
            className="input"
            placeholder="e.g. Corn delivery settlement or weekly deposit"
            value={memo}
            onChange={(e) => setMemo(e.target.value)}
          />
        </div>
      </form>
    </DrawerModal>
  );
}

export interface CheckbookTransferModalProps {
  open: boolean;
  onClose: () => void;
  defaultFromAccount: string;
  bankAccounts: CheckbookAccountOption[];
  allAccounts: CheckbookAccountOption[];
  onPreviewPosted?: (accountCode: string, entry: JournalEntryView) => void;
}

export function CheckbookTransferModal({
  open,
  onClose,
  defaultFromAccount,
  bankAccounts,
  allAccounts,
  onPreviewPosted,
}: CheckbookTransferModalProps) {
  const { activeTenant, isLiveServerConnected, pushToast, reportApiError } = useAppState();
  const queryClient = useQueryClient();

  const balanceSheetAccounts = useMemo(() => {
    const map = new Map<string, CheckbookAccountOption>();
    for (const a of bankAccounts) map.set(a.code, a);
    for (const a of allAccounts) {
      const t = a.accountType.toLowerCase();
      if (t.includes("asset") || t.includes("liability") || t.includes("equity")) {
        map.set(a.code, a);
      }
    }
    return Array.from(map.values()).sort((a, b) => a.code.localeCompare(b.code));
  }, [bankAccounts, allAccounts]);

  const [fromAccount, setFromAccount] = useState(defaultFromAccount || "1100");
  const [toAccount, setToAccount] = useState("1110");
  const [date, setDate] = useState(todayIsoDate);
  const [amount, setAmount] = useState("");
  const [memo, setMemo] = useState("");
  const [submitting, setSubmitting] = useState(false);

  useEffect(() => {
    if (!open) return;
    const initialFrom = defaultFromAccount || "1100";
    const initialTo =
      balanceSheetAccounts.find((a) => a.code !== initialFrom && (a.code === "1110" || a.code === "2050"))
        ?.code ??
      balanceSheetAccounts.find((a) => a.code !== initialFrom)?.code ??
      "1110";
    setFromAccount(initialFrom);
    setToAccount(initialTo);
    setDate(todayIsoDate());
    setAmount("");
    setMemo("");
  }, [open, defaultFromAccount, balanceSheetAccounts]);

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    const amtNum = parseDecimal(amount);
    if (fromAccount === toAccount) {
      pushToast({ tone: "warn", title: "Choose two different accounts for a transfer" });
      return;
    }
    if (amtNum <= 0) {
      pushToast({ tone: "warn", title: "Transfer amount must be greater than $0.00" });
      return;
    }

    const fromMeta = balanceSheetAccounts.find((a) => a.code === fromAccount);
    const toMeta = balanceSheetAccounts.find((a) => a.code === toAccount);
    const resolvedMemo =
      memo.trim() || `Transfer ${fromMeta?.name ?? fromAccount} to ${toMeta?.name ?? toAccount}`;

    if (!isLiveServerConnected) {
      onPreviewPosted?.(fromAccount, {
        id: `JE-XFER-${Date.now().toString().slice(-5)}`,
        date,
        description: resolvedMemo,
        reference: `XFER-${date.replace(/-/g, "")}`,
        is_reversed: false,
        total_debit: amtNum.toFixed(2),
        total_credit: amtNum.toFixed(2),
        account_delta: (-amtNum).toFixed(2),
        running_balance: "0.00",
        lines: [
          { account: toAccount, account_name: toMeta?.name ?? toAccount, debit: amtNum.toFixed(2), credit: "0.00", memo: resolvedMemo },
          { account: fromAccount, account_name: fromMeta?.name ?? fromAccount, debit: "0.00", credit: amtNum.toFixed(2), memo: resolvedMemo },
        ],
      });
      pushToast({
        tone: "ok",
        title: `Recorded Transfer (${formatMoney(amtNum)})`,
        detail: `${fromAccount} → ${toAccount} (preview mode).`,
      });
      onClose();
      return;
    }

    setSubmitting(true);
    try {
      await bomcadApi.booksOp(activeTenant, "books.transfer.record", {
        transfer_id: `XFER-${date.replace(/-/g, "")}-${Date.now().toString().slice(-4)}`,
        date,
        from_account: fromAccount,
        to_account: toAccount,
        amount: amtNum.toFixed(2),
        memo: resolvedMemo,
      });
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["finance-journal", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["books-accounts", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["statements", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["overview", activeTenant] }),
      ]);
      pushToast({
        tone: "ok",
        title: `Recorded Transfer (${formatMoney(amtNum)})`,
        detail: `Moved funds from ${fromAccount} to ${toAccount}.`,
      });
      onClose();
    } catch (err) {
      reportApiError("Record transfer", err);
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <DrawerModal
      open={open}
      onClose={onClose}
      title="Transfer Between Accounts"
      subtitle="Move money between bank accounts, pay down a credit card, or pay a line of credit without affecting profit or loss."
      variant="modal"
      width="md"
      testId="checkbook-transfer-drawer"
      footer={
        <>
          <button type="button" className="btn" onClick={onClose} disabled={submitting}>
            Cancel
          </button>
          <button
            type="submit"
            form="checkbook-transfer-form"
            className="btn btn-primary"
            disabled={submitting || fromAccount === toAccount}
            data-testid="checkbook-transfer-submit"
          >
            {submitting ? "Recording…" : "Record Transfer"}
          </button>
        </>
      }
    >
      <form
        id="checkbook-transfer-form"
        onSubmit={(e) => void handleSubmit(e)}
        style={{ display: "flex", flexDirection: "column", gap: 10 }}
      >
        <div className="form-grid">
          <div className="field">
            <label htmlFor="cb-xfer-from">Transfer From</label>
            <select
              id="cb-xfer-from"
              className="select mono"
              value={fromAccount}
              onChange={(e) => setFromAccount(e.target.value)}
            >
              {balanceSheetAccounts.map((a) => (
                <option key={a.code} value={a.code}>
                  {a.code} — {a.name}
                </option>
              ))}
            </select>
          </div>
          <div className="field">
            <label htmlFor="cb-xfer-to">Transfer To</label>
            <select
              id="cb-xfer-to"
              className="select mono"
              value={toAccount}
              onChange={(e) => setToAccount(e.target.value)}
            >
              {balanceSheetAccounts.map((a) => (
                <option key={a.code} value={a.code}>
                  {a.code} — {a.name}
                </option>
              ))}
            </select>
          </div>
          <div className="field">
            <label htmlFor="cb-xfer-date">Date</label>
            <input
              id="cb-xfer-date"
              type="date"
              className="input mono"
              value={date}
              onChange={(e) => setDate(e.target.value)}
              required
            />
          </div>
          <div className="field">
            <label htmlFor="cb-xfer-amt">Amount ($)</label>
            <input
              id="cb-xfer-amt"
              className="input mono num"
              placeholder="0.00"
              value={amount}
              onChange={(e) => setAmount(e.target.value)}
              required
            />
          </div>
        </div>

        <div className="field">
          <label htmlFor="cb-xfer-memo">Memo (Optional)</label>
          <input
            id="cb-xfer-memo"
            className="input"
            placeholder="e.g. Monthly credit card payment or savings transfer"
            value={memo}
            onChange={(e) => setMemo(e.target.value)}
          />
        </div>
      </form>
    </DrawerModal>
  );
}
