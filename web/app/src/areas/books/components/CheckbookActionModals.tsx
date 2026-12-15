import React, { useEffect, useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Plus, Printer, Trash2 } from "lucide-react";
import { bomcadApi } from "../../../api/client";
import { DrawerModal } from "../../../components/DrawerModal";
import {
  formatMoney,
  normalizeZero,
  parseDecimal,
  todayIsoDate,
  triggerBlobDownload,
} from "../../../lib/format";
import { useAppState } from "../../../state/AppStateContext";
import type { JournalEntryView } from "../../../types/domain";
import { AccountSearchSelect } from "./AccountSearchSelect";
import { ContactPickerField } from "./ContactsBookPanel";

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
  for (const preferred of ["6280", "6300", "6100", "6170"]) {
    if (preferred !== excludeCode && accounts.some((a) => a.code === preferred)) {
      return preferred;
    }
  }
  return (
    accounts.find(
      (a) =>
        a.code !== excludeCode &&
        (a.accountType.toLowerCase().includes("expense") || a.code.startsWith("6") || a.code.startsWith("5")),
    )?.code ?? "6280"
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

function readStoredCheckOffsets(): { offsetX: number; offsetY: number; hasOffset: boolean } {
  let rawX: string | null = null;
  let rawY: string | null = null;
  try {
    rawX = localStorage.getItem("bomcad.checkOffsetX");
    rawY = localStorage.getItem("bomcad.checkOffsetY");
  } catch {
    // Ignore restricted storage contexts.
  }
  const offsetX = rawX && Number.isFinite(Number(rawX)) ? Number(rawX) : 0;
  const offsetY = rawY && Number.isFinite(Number(rawY)) ? Number(rawY) : 0;
  return { offsetX, offsetY, hasOffset: offsetX !== 0 || offsetY !== 0 };
}

export interface CheckbookWriteCheckModalProps {
  open: boolean;
  onClose: () => void;
  defaultBankAccount: string;
  bankAccounts: CheckbookAccountOption[];
  allAccounts: CheckbookAccountOption[];
  onPreviewPosted?: (accountCode: string, entry: JournalEntryView) => void;
}

interface CheckSplitDraft {
  id: string;
  accountCode: string;
  amount: string;
  enterprise: string;
  fieldTract: string;
  memo: string;
}

export function CheckbookWriteCheckModal({
  open,
  onClose,
  defaultBankAccount,
  bankAccounts,
  allAccounts,
  onPreviewPosted,
}: CheckbookWriteCheckModalProps) {
  const {
    activeTenant,
    activeTenantObj,
    activeTenantProfile,
    isLiveServerConnected,
    liveAuthenticated,
    pushToast,
    reportApiError,
  } = useAppState();
  const queryClient = useQueryClient();
  const isAgFarm = activeTenantProfile === "ag_farm";

  const [bankAccount, setBankAccount] = useState(defaultBankAccount || "1100");
  const [checkNumber, setCheckNumber] = useState("");
  const [date, setDate] = useState(todayIsoDate);
  const [payeeVendorId, setPayeeVendorId] = useState("");
  const [payeeVendor1099, setPayeeVendor1099] = useState(false);
  const [payeeName, setPayeeName] = useState("");
  const [memo, setMemo] = useState("");
  const [checkStock, setCheckStock] = useState<"preprinted" | "blank">("preprinted");
  const [lines, setLines] = useState<CheckSplitDraft[]>([
    { id: "chk-l-1", accountCode: "6280", amount: "", enterprise: "", fieldTract: "", memo: "" },
  ]);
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
    const defCat = defaultExpenseAccount(allAccounts, resolvedBank);
    setBankAccount(resolvedBank);
    setDate(todayIsoDate());
    setPayeeVendorId("");
    setPayeeVendor1099(false);
    setPayeeName("");
    setMemo("");
    setLines([
      { id: "chk-l-1", accountCode: defCat, amount: "", enterprise: "", fieldTract: "", memo: "" },
    ]);
  }, [open, defaultBankAccount, bankAccounts, allAccounts]);

  useEffect(() => {
    if (open && nextNumQuery.data?.next_check_number) {
      setCheckNumber(String(nextNumQuery.data.next_check_number));
    } else if (open && !isLiveServerConnected && !checkNumber) {
      setCheckNumber("1043");
    }
  }, [open, nextNumQuery.data, isLiveServerConnected]);

  const totalAmount = useMemo(
    () => normalizeZero(lines.reduce((sum, l) => sum + parseDecimal(l.amount), 0)),
    [lines],
  );
  const checkCategoryAccounts = useMemo(
    () => allAccounts.filter((a) => a.code !== bankAccount),
    [allAccounts, bankAccount],
  );

  const submitCheck = async (printPdf: boolean) => {
    if (!payeeName.trim()) {
      pushToast({ tone: "warn", title: "Enter a payee name" });
      return;
    }
    const hasInvalidLine = lines.some((l) => {
      const raw = l.amount.trim();
      if (!raw) return false;
      const parsed = Number(raw.replace(/[$,\s]/g, ""));
      return !Number.isFinite(parsed) || normalizeZero(parsed) === 0;
    });
    if (hasInvalidLine) {
      pushToast({
        tone: "warn",
        title: "Split line amounts must be non-zero numbers",
        detail:
          "Signed negative offset lines (e.g. -$320.00 credit) are supported when the net check total is positive.",
      });
      return;
    }

    const cleanedLines = lines
      .filter((l) => {
        if (!l.accountCode.trim() || !l.amount.trim()) return false;
        const parsed = parseDecimal(l.amount);
        return Number.isFinite(parsed) && normalizeZero(parsed) !== 0;
      })
      .map((l) => {
        const dims: Record<string, string> = {};
        if (l.enterprise.trim()) dims.enterprise = l.enterprise.trim();
        if (l.fieldTract.trim()) dims.field_tract = l.fieldTract.trim();
        return {
          account_code: l.accountCode.trim(),
          amount: parseDecimal(l.amount).toFixed(2),
          memo: l.memo.trim() || memo.trim() || `Check to ${payeeName.trim()}`,
          ...(Object.keys(dims).length > 0 ? { dimensions: dims } : {}),
        };
      });

    const netTotal = normalizeZero(
      cleanedLines.reduce((sum, l) => sum + parseDecimal(l.amount), 0),
    );
    if (cleanedLines.length === 0 || netTotal <= 0) {
      pushToast({
        tone: "warn",
        title: "Net check amount must be greater than $0.00",
        detail:
          "Signed negative offset lines (e.g. -$320.00 patronage credit) are allowed when the net check total stays positive.",
      });
      return;
    }

    if (!isLiveServerConnected) {
      const bankName = bankAccounts.find((a) => a.code === bankAccount)?.name ?? `Account ${bankAccount}`;
      const numLabel = checkNumber.trim() || "1043";
      const grossDebit = cleanedLines
        .filter((cl) => parseDecimal(cl.amount) > 0)
        .reduce((sum, cl) => sum + parseDecimal(cl.amount), 0);
      onPreviewPosted?.(bankAccount, {
        id: `JE-CHK-${Date.now().toString().slice(-5)}`,
        date,
        description: `${payeeName.trim()}${memo.trim() ? ` — ${memo.trim()}` : ""}`,
        reference: `CHK #${numLabel}`,
        is_reversed: false,
        total_debit: grossDebit.toFixed(2),
        total_credit: grossDebit.toFixed(2),
        account_delta: (-netTotal).toFixed(2),
        running_balance: "0.00",
        lines: [
          ...cleanedLines.map((cl) => {
            const amt = parseDecimal(cl.amount);
            return {
              account: cl.account_code,
              account_name: allAccounts.find((a) => a.code === cl.account_code)?.name ?? `Account ${cl.account_code}`,
              debit: amt > 0 ? amt.toFixed(2) : "0.00",
              credit: amt < 0 ? Math.abs(amt).toFixed(2) : "0.00",
              memo: cl.memo,
            };
          }),
          {
            account: bankAccount,
            account_name: bankName,
            debit: "0.00",
            credit: netTotal.toFixed(2),
            memo: `Check #${numLabel}`,
          },
        ],
      });
      pushToast({
        tone: "ok",
        title: `Recorded Check #${numLabel} to ${payeeName.trim()} (${formatMoney(netTotal)})`,
        detail: printPdf
          ? "Preview mode — sign in to download printable 3-part Laser Check PDF."
          : "Added to preview register.",
      });
      onClose();
      return;
    }

    setSubmitting(true);
    try {
      const res = await bomcadApi.booksOp<{ check_id?: string; check_number?: string }>(
        activeTenant,
        "books.checks.write",
        {
          check_number: checkNumber.trim() || undefined,
          bank_account_code: bankAccount,
          date,
          ...(payeeVendorId.trim() ? { payee_vendor_id: payeeVendorId.trim() } : {}),
          payee_name: payeeName.trim(),
          memo: memo.trim(),
          lines: cleanedLines,
        },
      );
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["finance-journal", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["books-accounts", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["books-checks", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["books-checks-next-number", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["books-1099", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["statements", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["overview", activeTenant] }),
      ]);

      const writtenCheckNum = String(res.check_number ?? checkNumber);
      if (printPdf) {
        try {
          const { offsetX, offsetY, hasOffset } = readStoredCheckOffsets();
          if (res.check_id && !hasOffset) {
            const pdf = await bomcadApi.downloadCheckPdfWithStock(
              activeTenant,
              res.check_id,
              checkStock,
            );
            triggerBlobDownload(pdf.blob, pdf.filename);
          } else if (res.check_id) {
            const pdf = await bomcadApi.downloadCheckPdf(activeTenant, {
              company: activeTenantObj?.companies?.[0],
              check_id: res.check_id,
              preprinted_stock: checkStock === "preprinted",
              draw_form_guides: checkStock === "blank",
              offset_x_mm: offsetX,
              offset_y_mm: offsetY,
            });
            triggerBlobDownload(pdf.blob, pdf.filename);
          } else {
            const pdf = await bomcadApi.downloadCheckPdf(activeTenant, {
              company: activeTenantObj?.companies?.[0],
              check_number: writtenCheckNum,
              date,
              payee_name: payeeName.trim(),
              amount: netTotal.toFixed(2),
              memo: memo.trim(),
              preprinted_stock: checkStock === "preprinted",
              draw_form_guides: checkStock === "blank",
              ...(hasOffset ? { offset_x_mm: offsetX, offset_y_mm: offsetY } : {}),
              stub_lines: cleanedLines.map((cl) => ({
                reference: `CHK-${writtenCheckNum}`,
                date,
                account_code: cl.account_code,
                description: cl.memo,
                amount: cl.amount,
              })),
            });
            triggerBlobDownload(pdf.blob, pdf.filename);
          }
        } catch (pdfErr) {
          reportApiError(`Download check #${writtenCheckNum} PDF`, pdfErr);
        }
      }

      pushToast({
        tone: "ok",
        title: `${printPdf ? "Recorded & Downloaded" : "Recorded"} Check #${writtenCheckNum} (${formatMoney(netTotal)})`,
        detail: `Paid ${payeeName.trim()} across ${cleanedLines.length} line(s) from account ${bankAccount}.`,
      });
      onClose();
    } catch (err) {
      reportApiError("Write check", err);
    } finally {
      setSubmitting(false);
    }
  };

  const handleSubmit = (e: React.FormEvent) => {
    e.preventDefault();
    void submitCheck(false);
  };

  return (
    <DrawerModal
      open={open}
      onClose={onClose}
      title="Write Check"
      subtitle="Supports multi-line category splits, Enterprise/Field tags, 1099 vendor links, and printable voucher PDFs."
      variant="modal"
      width="lg"
      testId="checkbook-write-check-drawer"
      footer={
        <>
          <button type="button" className="btn" onClick={onClose} disabled={submitting}>
            Cancel
          </button>
          <button
            type="button"
            className="btn"
            disabled={submitting}
            onClick={() => void submitCheck(true)}
            data-testid="checkbook-write-check-print-btn"
          >
            <Printer size={13} />
            <span>{submitting ? "Working…" : "Save & Print Check PDF"}</span>
          </button>
          <button
            type="submit"
            form="checkbook-write-check-form"
            className="btn btn-primary"
            disabled={submitting}
            data-testid="checkbook-write-check-submit"
          >
            {submitting ? "Recording…" : `Record Check (${formatMoney(totalAmount)})`}
          </button>
        </>
      }
    >
      <form
        id="checkbook-write-check-form"
        onSubmit={handleSubmit}
        style={{ display: "flex", flexDirection: "column", gap: 10 }}
      >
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
            <label htmlFor="cb-chk-stock">Check Stock</label>
            <select
              id="cb-chk-stock"
              className="select"
              value={checkStock}
              onChange={(e) =>
                setCheckStock(e.target.value === "preprinted" ? "preprinted" : "blank")
              }
              data-testid="checkbook-check-stock-select"
            >
              <option value="preprinted">Pre-Printed Check Stock</option>
              <option value="blank">Blank Check Stock</option>
            </select>
          </div>
        </div>

        <ContactPickerField
          kind="vendors"
          label="Saved Vendor / 1099 Payee (Optional)"
          selectedId={payeeVendorId}
          selectedName={payeeName}
          testId="checkbook-check-vendor-picker"
          onSelect={(vendor) => {
            setPayeeVendorId(vendor.id);
            setPayeeName(vendor.name);
            setPayeeVendor1099(Boolean(vendor.track1099));
            if (vendor.defaultExpenseAccount && lines.length === 1) {
              setLines((prev) =>
                prev.map((row, i) =>
                  i === 0 ? { ...row, accountCode: vendor.defaultExpenseAccount! } : row,
                ),
              );
            }
          }}
        />

        <div className="form-grid">
          <div className="field">
            <label htmlFor="cb-chk-payee">
              Pay to the Order of
              {payeeVendor1099 && (
                <span className="badge badge-amber" style={{ marginLeft: 6 }}>
                  1099 Tracked
                </span>
              )}
            </label>
            <input
              id="cb-chk-payee"
              className="input"
              placeholder={isAgFarm ? "e.g. Frontier Ag Co-op" : "e.g. Supplier or Payee Name"}
              value={payeeName}
              onChange={(e) => setPayeeName(e.target.value)}
              required
            />
          </div>
          <div className="field">
            <label htmlFor="cb-chk-memo">Check Memo (Optional)</label>
            <input
              id="cb-chk-memo"
              className="input"
              placeholder="Printed on check memo line"
              value={memo}
              onChange={(e) => setMemo(e.target.value)}
            />
          </div>
        </div>

        {/* Multi-line category splits with Enterprise & Field tags */}
        <div className="card" style={{ margin: 0 }}>
          <div className="card-header">
            <span className="card-title">
              Category Splits ({lines.length}) · Net{" "}
              <span className="money" data-testid="checkbook-check-net-total">
                {formatMoney(totalAmount)}
              </span>
            </span>
            <button
              type="button"
              className="btn"
              onClick={() =>
                setLines((prev) => [
                  ...prev,
                  {
                    id: `chk-l-${Date.now()}-${prev.length}`,
                    accountCode: defaultExpenseAccount(allAccounts, bankAccount),
                    amount: "",
                    enterprise: "",
                    fieldTract: "",
                    memo: "",
                  },
                ])
              }
              data-testid="checkbook-check-add-split-btn"
            >
              <Plus size={12} />
              <span>Add Split Line</span>
            </button>
          </div>
          <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 10 }}>
            {lines.map((line, idx) => (
              <div
                key={line.id}
                style={{
                  display: "flex",
                  flexDirection: "column",
                  gap: 6,
                  paddingTop: idx > 0 ? 10 : 0,
                  borderTop: idx > 0 ? "1px solid var(--line-subtle)" : undefined,
                }}
              >
                <div
                  style={{
                    display: "grid",
                    gridTemplateColumns: "minmax(220px, 1.8fr) minmax(135px, 0.9fr) auto",
                    gap: 8,
                    alignItems: "end",
                  }}
                >
                  <div className="field">
                    <label htmlFor={`cb-chk-cat-${idx}`}>Category Account</label>
                    <AccountSearchSelect
                      id={`cb-chk-cat-${idx}`}
                      accounts={checkCategoryAccounts}
                      value={line.accountCode}
                      placeholder="Search account code or name…"
                      testId={`checkbook-check-account-${idx}`}
                      required
                      onChange={(code) =>
                        setLines((prev) =>
                          prev.map((r) => (r.id === line.id ? { ...r, accountCode: code } : r)),
                        )
                      }
                    />
                  </div>
                  <div className="field">
                    <label htmlFor={`cb-chk-amt-${idx}`}>
                      {idx === 0 ? "Amount ($)" : `Line ${idx + 1} ($)`}
                    </label>
                    <input
                      id={`cb-chk-amt-${idx}`}
                      className="input mono num"
                      placeholder="0.00"
                      value={line.amount}
                      onChange={(e) =>
                        setLines((prev) =>
                          prev.map((r) => (r.id === line.id ? { ...r, amount: e.target.value } : r)),
                        )
                      }
                      required
                    />
                  </div>
                  <button
                    type="button"
                    className="btn btn-icon btn-ghost"
                    aria-label="Remove check split line"
                    disabled={lines.length <= 1}
                    onClick={() => setLines((prev) => prev.filter((r) => r.id !== line.id))}
                  >
                    <Trash2 size={13} />
                  </button>
                </div>
                <div
                  style={{
                    display: "grid",
                    gridTemplateColumns: "1fr 1fr",
                    gap: 8,
                  }}
                >
                  <div className="field">
                    <label htmlFor={`cb-chk-ent-${idx}`}>Enterprise</label>
                    <input
                      id={`cb-chk-ent-${idx}`}
                      className="input"
                      placeholder={isAgFarm ? "e.g. corn-2026" : "Optional"}
                      value={line.enterprise}
                      onChange={(e) =>
                        setLines((prev) =>
                          prev.map((r) => (r.id === line.id ? { ...r, enterprise: e.target.value } : r)),
                        )
                      }
                    />
                  </div>
                  <div className="field">
                    <label htmlFor={`cb-chk-field-${idx}`}>
                      {isAgFarm ? "Field / Tract" : "Line Note"}
                    </label>
                    <input
                      id={`cb-chk-field-${idx}`}
                      className="input"
                      placeholder={isAgFarm ? "e.g. North 80" : "Optional"}
                      value={isAgFarm ? line.fieldTract : line.memo}
                      onChange={(e) =>
                        setLines((prev) =>
                          prev.map((r) =>
                            r.id === line.id
                              ? isAgFarm
                                ? { ...r, fieldTract: e.target.value }
                                : { ...r, memo: e.target.value }
                              : r,
                          ),
                        )
                      }
                    />
                  </div>
                </div>
              </div>
            ))}
            <div style={{ fontSize: "var(--fs-xs)", color: "var(--ink-muted)" }}>
              Enter a negative amount (e.g. -320.00) for a credit or rebate offset line.
            </div>
          </div>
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
  const { activeTenant, activeTenantProfile, isLiveServerConnected, pushToast, reportApiError } =
    useAppState();
  const queryClient = useQueryClient();
  const isAgFarm = activeTenantProfile === "ag_farm";

  const [depositKind, setDepositKind] = useState<"direct" | "undeposited" | "customer_retainer">(
    "direct",
  );
  const [bankAccount, setBankAccount] = useState(defaultBankAccount || "1100");
  const [date, setDate] = useState(todayIsoDate);
  const [fromName, setFromName] = useState("");
  const [retainerAmount, setRetainerAmount] = useState("");
  const [reference, setReference] = useState("");
  const [memo, setMemo] = useState("");
  const [splitLines, setSplitLines] = useState<CheckSplitDraft[]>([
    { id: "dep-l-1", accountCode: "4000", amount: "", enterprise: "", fieldTract: "", memo: "" },
  ]);
  const [submitting, setSubmitting] = useState(false);

  useEffect(() => {
    if (!open) return;
    const resolvedBank =
      bankAccounts.some((b) => b.code === defaultBankAccount)
        ? defaultBankAccount
        : "1100";
    const defRev = defaultRevenueAccount(allAccounts, resolvedBank);
    setBankAccount(resolvedBank);
    setDepositKind("direct");
    setDate(todayIsoDate());
    setFromName("");
    setRetainerAmount("");
    setReference("");
    setMemo("");
    setSplitLines([
      { id: "dep-l-1", accountCode: defRev, amount: "", enterprise: "", fieldTract: "", memo: "" },
    ]);
  }, [open, defaultBankAccount, bankAccounts, allAccounts]);

  const effectiveBankAccount = depositKind === "undeposited" ? "1120" : bankAccount;
  const depositSourceAccounts = useMemo(
    () => allAccounts.filter((a) => a.code !== effectiveBankAccount),
    [allAccounts, effectiveBankAccount],
  );
  const totalDepositAmount = useMemo(() => {
    if (depositKind === "customer_retainer") {
      return Math.max(0, parseDecimal(retainerAmount));
    }
    return normalizeZero(splitLines.reduce((sum, l) => sum + parseDecimal(l.amount), 0));
  }, [depositKind, retainerAmount, splitLines]);

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();

    const desc =
      memo.trim() ||
      (fromName.trim() ? `Deposit — ${fromName.trim()}` : "Bank Deposit");

    if (depositKind === "customer_retainer") {
      if (totalDepositAmount <= 0) {
        pushToast({ tone: "warn", title: "Deposit amount must be greater than $0.00" });
        return;
      }
      if (!isLiveServerConnected) {
        const bankName =
          bankAccounts.find((a) => a.code === bankAccount)?.name ?? `Account ${bankAccount}`;
        onPreviewPosted?.(bankAccount, {
          id: `JE-DEP-${Date.now().toString().slice(-5)}`,
          date,
          description: desc,
          reference: reference.trim() || "DEPOSIT",
          is_reversed: false,
          total_debit: totalDepositAmount.toFixed(2),
          total_credit: totalDepositAmount.toFixed(2),
          account_delta: totalDepositAmount.toFixed(2),
          running_balance: "0.00",
          lines: [
            { account: bankAccount, account_name: bankName, debit: totalDepositAmount.toFixed(2), credit: "0.00", memo: desc },
            { account: "2400", account_name: "Customer Deposits", debit: "0.00", credit: totalDepositAmount.toFixed(2), memo: desc },
          ],
        });
        pushToast({ tone: "ok", title: `Recorded Customer Deposit (${formatMoney(totalDepositAmount)})` });
        onClose();
        return;
      }

      setSubmitting(true);
      try {
        const cleanCustomer = fromName.trim() || "Customer";
        const slug =
          cleanCustomer
            .toUpperCase()
            .replace(/[^A-Z0-9]+/g, "-")
            .replace(/^-+|-+$/g, "")
            .slice(0, 14) || "CUST";
        await bomcadApi.booksOp(activeTenant, "books.deposits.record", {
          deposit_id: `DEP-${date.replace(/-/g, "")}-${Date.now().toString().slice(-4)}`,
          date,
          customer_id: `C-${slug}`,
          customer_name: cleanCustomer,
          amount: totalDepositAmount.toFixed(2),
          deposit_account: bankAccount,
          deferred_revenue_account: "2400",
          description: desc,
        });
        await Promise.all([
          queryClient.invalidateQueries({ queryKey: ["finance-journal", activeTenant] }),
          queryClient.invalidateQueries({ queryKey: ["books-accounts", activeTenant] }),
          queryClient.invalidateQueries({ queryKey: ["statements", activeTenant] }),
          queryClient.invalidateQueries({ queryKey: ["overview", activeTenant] }),
        ]);
        pushToast({
          tone: "ok",
          title: `Recorded Customer Deposit (${formatMoney(totalDepositAmount)})`,
          detail: `Deposited into ${bankAccount} / Cr 2400 Unearned Revenue.`,
        });
        onClose();
      } catch (err) {
        reportApiError("Record customer deposit", err);
      } finally {
        setSubmitting(false);
      }
      return;
    }

    const hasInvalidLine = splitLines.some((l) => {
      const raw = l.amount.trim();
      if (!raw) return false;
      const parsed = Number(raw.replace(/[$,\s]/g, ""));
      return !Number.isFinite(parsed) || normalizeZero(parsed) === 0;
    });
    if (hasInvalidLine) {
      pushToast({
        tone: "warn",
        title: "Split line amounts must be non-zero numbers",
        detail:
          "Signed negative deduction lines (e.g. -$450.00 drying or checkoff fee) are supported when the net deposit total is positive.",
      });
      return;
    }

    const cleanedSplits = splitLines
      .filter((l) => {
        if (!l.accountCode.trim() || !l.amount.trim()) return false;
        const parsed = parseDecimal(l.amount);
        return Number.isFinite(parsed) && normalizeZero(parsed) !== 0;
      })
      .map((l) => {
        const amt = parseDecimal(l.amount);
        const dims: Record<string, string> = {};
        if (l.enterprise.trim()) dims.enterprise = l.enterprise.trim();
        if (l.fieldTract.trim()) dims.field_tract = l.fieldTract.trim();
        return {
          account: l.accountCode.trim(),
          ...(amt > 0 ? { credit: amt.toFixed(2) } : { debit: Math.abs(amt).toFixed(2) }),
          signedAmount: amt,
          memo: l.memo.trim() || desc,
          ...(Object.keys(dims).length > 0 ? { dimensions: dims } : {}),
        };
      });

    const netTotal = normalizeZero(cleanedSplits.reduce((sum, cl) => sum + cl.signedAmount, 0));
    if (cleanedSplits.length === 0 || netTotal <= 0) {
      pushToast({
        tone: "warn",
        title: "Net deposit amount must be greater than $0.00",
        detail:
          "Signed negative deduction lines (e.g. -$450.00 drying or checkoff fee) are allowed when the net deposit stays positive.",
      });
      return;
    }

    if (!isLiveServerConnected) {
      const bankName =
        bankAccounts.find((a) => a.code === effectiveBankAccount)?.name ??
        `Account ${effectiveBankAccount}`;
      const grossCredits = cleanedSplits
        .filter((cl) => cl.signedAmount > 0)
        .reduce((sum, cl) => sum + cl.signedAmount, 0);
      onPreviewPosted?.(effectiveBankAccount, {
        id: `JE-DEP-${Date.now().toString().slice(-5)}`,
        date,
        description: desc,
        reference: reference.trim() || "DEPOSIT",
        is_reversed: false,
        total_debit: grossCredits.toFixed(2),
        total_credit: grossCredits.toFixed(2),
        account_delta: netTotal.toFixed(2),
        running_balance: "0.00",
        lines: [
          {
            account: effectiveBankAccount,
            account_name: bankName,
            debit: netTotal.toFixed(2),
            credit: "0.00",
            memo: desc,
          },
          ...cleanedSplits.map((cl) => ({
            account: cl.account,
            account_name: allAccounts.find((a) => a.code === cl.account)?.name ?? `Account ${cl.account}`,
            debit: "debit" in cl ? cl.debit : "0.00",
            credit: "credit" in cl ? cl.credit : "0.00",
            memo: cl.memo,
          })),
        ],
      });
      pushToast({
        tone: "ok",
        title: `Recorded Deposit (${formatMoney(netTotal)})`,
        detail: `Added to ${effectiveBankAccount} preview register.`,
      });
      onClose();
      return;
    }

    setSubmitting(true);
    try {
      const journalSplits = cleanedSplits.map(({ signedAmount: _signedAmount, ...rest }) => rest);
      await bomcadApi.booksOp(activeTenant, "books.journal.post", {
        entry_id: `DEP-${date.replace(/-/g, "")}-${Date.now().toString().slice(-4)}`,
        date,
        reference: reference.trim() || (depositKind === "undeposited" ? "UNDEP-1120" : "DEPOSIT"),
        memo: desc,
        lines: [
          { account: effectiveBankAccount, debit: netTotal.toFixed(2), memo: desc },
          ...journalSplits,
        ],
      });
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["finance-journal", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["books-accounts", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["books-undeposited", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["statements", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["overview", activeTenant] }),
      ]);
      pushToast({
        tone: "ok",
        title: `Recorded Deposit (${formatMoney(netTotal)})`,
        detail:
          depositKind === "undeposited"
            ? "Held in Undeposited Funds (1120) until your bank deposit batch."
            : `Deposited into account ${effectiveBankAccount} across ${cleanedSplits.length} line(s).`,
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
      subtitle="Supports multi-line income splits, Enterprise/Field tags, Undeposited Funds (1120), and customer prepayments."
      variant="modal"
      width="lg"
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
            {submitting ? "Recording…" : `Record Deposit (${formatMoney(totalDepositAmount)})`}
          </button>
        </>
      }
    >
      <form
        id="checkbook-record-deposit-form"
        onSubmit={(e) => void handleSubmit(e)}
        style={{ display: "flex", flexDirection: "column", gap: 10 }}
      >
        <div className="segmented" role="group" aria-label="Deposit type" style={{ alignSelf: "flex-start" }}>
          <button
            type="button"
            className={depositKind === "direct" ? "active" : ""}
            onClick={() => setDepositKind("direct")}
          >
            Direct Bank Deposit
          </button>
          <button
            type="button"
            className={depositKind === "undeposited" ? "active" : ""}
            onClick={() => setDepositKind("undeposited")}
            data-testid="deposit-kind-undeposited"
          >
            Undeposited Funds (1120)
          </button>
          <button
            type="button"
            className={depositKind === "customer_retainer" ? "active" : ""}
            onClick={() => setDepositKind("customer_retainer")}
          >
            Customer Prepayment (2400)
          </button>
        </div>

        <div className="form-grid">
          {depositKind !== "undeposited" ? (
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
          ) : (
            <div className="field">
              <label>Holding Account</label>
              <input className="input mono" value="1120 — Undeposited Funds" readOnly />
            </div>
          )}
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
            <label htmlFor="cb-dep-from">
              {depositKind === "customer_retainer" ? "Customer Name" : "Received From"}
            </label>
            <input
              id="cb-dep-from"
              className="input"
              placeholder={isAgFarm ? "e.g. Grain Elevator / Auction Barn" : "e.g. Customer Name"}
              value={fromName}
              onChange={(e) => setFromName(e.target.value)}
              required={depositKind === "customer_retainer"}
            />
          </div>
          {depositKind === "customer_retainer" ? (
            <div className="field">
              <label htmlFor="cb-dep-amt">Amount ($)</label>
              <input
                id="cb-dep-amt"
                className="input mono num"
                placeholder="0.00"
                value={retainerAmount}
                onChange={(e) => setRetainerAmount(e.target.value)}
                required
              />
            </div>
          ) : (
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
          )}
        </div>

        {depositKind !== "customer_retainer" && (
          <div className="card" style={{ margin: 0 }}>
            <div className="card-header">
              <span className="card-title">
                Deposit Source Splits ({splitLines.length}) · Net{" "}
                <span className="money" data-testid="checkbook-deposit-net-total">
                  {formatMoney(totalDepositAmount)}
                </span>
              </span>
              <button
                type="button"
                className="btn"
                onClick={() =>
                  setSplitLines((prev) => [
                    ...prev,
                    {
                      id: `dep-l-${Date.now()}-${prev.length}`,
                      accountCode: defaultRevenueAccount(allAccounts, effectiveBankAccount),
                      amount: "",
                      enterprise: "",
                      fieldTract: "",
                      memo: "",
                    },
                  ])
                }
                data-testid="checkbook-deposit-add-split-btn"
              >
                <Plus size={12} />
                <span>Add Split Line</span>
              </button>
            </div>
            <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 10 }}>
              {splitLines.map((line, idx) => (
                <div
                  key={line.id}
                  style={{
                    display: "flex",
                    flexDirection: "column",
                    gap: 6,
                    paddingTop: idx > 0 ? 10 : 0,
                    borderTop: idx > 0 ? "1px solid var(--line-subtle)" : undefined,
                  }}
                >
                  <div
                    style={{
                      display: "grid",
                      gridTemplateColumns: "minmax(220px, 1.8fr) minmax(135px, 0.9fr) auto",
                      gap: 8,
                      alignItems: "end",
                    }}
                  >
                    <div className="field">
                      <label htmlFor={`cb-dep-cat-${idx}`}>Source / Income Account</label>
                      <AccountSearchSelect
                        id={`cb-dep-cat-${idx}`}
                        accounts={depositSourceAccounts}
                        value={line.accountCode}
                        placeholder="Search account code or name…"
                        testId={`checkbook-deposit-account-${idx}`}
                        required
                        onChange={(code) =>
                          setSplitLines((prev) =>
                            prev.map((r) => (r.id === line.id ? { ...r, accountCode: code } : r)),
                          )
                        }
                      />
                    </div>
                    <div className="field">
                      <label htmlFor={`cb-dep-amt-${idx}`}>
                        {idx === 0 ? "Amount ($)" : `Line ${idx + 1} ($)`}
                      </label>
                      <input
                        id={`cb-dep-amt-${idx}`}
                        className="input mono num"
                        placeholder="0.00"
                        value={line.amount}
                        onChange={(e) =>
                          setSplitLines((prev) =>
                            prev.map((r) => (r.id === line.id ? { ...r, amount: e.target.value } : r)),
                          )
                        }
                        required
                      />
                    </div>
                    <button
                      type="button"
                      className="btn btn-icon btn-ghost"
                      aria-label="Remove deposit split line"
                      disabled={splitLines.length <= 1}
                      onClick={() => setSplitLines((prev) => prev.filter((r) => r.id !== line.id))}
                    >
                      <Trash2 size={13} />
                    </button>
                  </div>
                  <div
                    style={{
                      display: "grid",
                      gridTemplateColumns: "1fr 1fr",
                      gap: 8,
                    }}
                  >
                    <div className="field">
                      <label htmlFor={`cb-dep-ent-${idx}`}>Enterprise</label>
                      <input
                        id={`cb-dep-ent-${idx}`}
                        className="input"
                        placeholder={isAgFarm ? "e.g. corn-2026" : "Optional"}
                        value={line.enterprise}
                        onChange={(e) =>
                          setSplitLines((prev) =>
                            prev.map((r) => (r.id === line.id ? { ...r, enterprise: e.target.value } : r)),
                          )
                        }
                      />
                    </div>
                    <div className="field">
                      <label htmlFor={`cb-dep-field-${idx}`}>
                        {isAgFarm ? "Field / Tract" : "Line Note"}
                      </label>
                      <input
                        id={`cb-dep-field-${idx}`}
                        className="input"
                        placeholder={isAgFarm ? "e.g. South 160" : "Optional"}
                        value={isAgFarm ? line.fieldTract : line.memo}
                        onChange={(e) =>
                          setSplitLines((prev) =>
                            prev.map((r) =>
                              r.id === line.id
                                ? isAgFarm
                                  ? { ...r, fieldTract: e.target.value }
                                  : { ...r, memo: e.target.value }
                                : r,
                            ),
                          )
                        }
                      />
                    </div>
                  </div>
                </div>
              ))}
              <div style={{ fontSize: "var(--fs-xs)", color: "var(--ink-muted)" }}>
                Enter a negative amount (e.g. -450.00) for drying, hauling, or checkoff deductions.
              </div>
            </div>
          </div>
        )}

        <div className="field">
          <label htmlFor="cb-dep-memo">Description / Memo</label>
          <input
            id="cb-dep-memo"
            className="input"
            placeholder={isAgFarm ? "e.g. Corn delivery settlement or auction proceeds" : "e.g. Weekly bank deposit"}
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

export interface VoidConfirmTarget {
  mode: "void_check" | "reverse_entry";
  label: string;
  entryDate: string;
  amount?: string;
  defaultReason: string;
  onConfirm: (date: string, reason: string) => Promise<boolean>;
}

export interface VoidCheckConfirmModalProps {
  target: VoidConfirmTarget | null;
  onClose: () => void;
}

export function VoidCheckConfirmModal({ target, onClose }: VoidCheckConfirmModalProps) {
  const [voidDate, setVoidDate] = useState(todayIsoDate);
  const [reason, setReason] = useState("");
  const [submitting, setSubmitting] = useState(false);

  useEffect(() => {
    if (!target) return;
    const today = todayIsoDate();
    const initialDate =
      target.entryDate && target.entryDate > today ? target.entryDate : today;
    setVoidDate(initialDate);
    setReason(target.defaultReason);
    setSubmitting(false);
  }, [target]);

  const isCheck = target?.mode === "void_check";

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!target || !voidDate.trim()) return;
    const trimmedReason = reason.trim() || target.defaultReason;
    setSubmitting(true);
    try {
      const ok = await target.onConfirm(voidDate.trim(), trimmedReason);
      if (ok) onClose();
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <DrawerModal
      open={Boolean(target)}
      onClose={submitting ? () => {} : onClose}
      title={isCheck ? "Void Check" : "Reverse Journal Entry"}
      subtitle={
        target
          ? `${target.label}${target.amount ? ` · ${formatMoney(target.amount)}` : ""}${target.entryDate ? ` · Original date ${target.entryDate}` : ""}`
          : undefined
      }
      variant="modal"
      width="sm"
      testId="void-check-confirm-modal"
      footer={
        <>
          <button type="button" className="btn" onClick={onClose} disabled={submitting}>
            Cancel
          </button>
          <button
            type="submit"
            form="void-check-confirm-form"
            className="btn btn-danger"
            disabled={submitting || !voidDate.trim() || !reason.trim()}
            data-testid="void-confirm-submit-btn"
          >
            {submitting
              ? isCheck
                ? "Voiding…"
                : "Reversing…"
              : isCheck
                ? "Void check"
                : "Reverse entry"}
          </button>
        </>
      }
    >
      <form
        id="void-check-confirm-form"
        onSubmit={(e) => void handleSubmit(e)}
        style={{ display: "flex", flexDirection: "column", gap: 10 }}
      >
        <div className="field">
          <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 8 }}>
            <label htmlFor="void-confirm-date">
              {isCheck ? "Void Date" : "Reversal Date"}
            </label>
            {target?.entryDate && voidDate !== target.entryDate && (
              <button
                type="button"
                className="btn btn-ghost"
                style={{ height: 22, padding: "0 6px", fontSize: 11 }}
                onClick={() => setVoidDate(target.entryDate)}
                data-testid="void-confirm-use-orig-date-btn"
              >
                Use original date ({target.entryDate})
              </button>
            )}
          </div>
          <input
            id="void-confirm-date"
            type="date"
            className="input mono"
            value={voidDate}
            onChange={(e) => setVoidDate(e.target.value)}
            required
            data-testid="void-confirm-date-input"
          />
        </div>
        <div className="field">
          <label htmlFor="void-confirm-reason">Reason</label>
          <input
            id="void-confirm-reason"
            className="input"
            placeholder={isCheck ? "e.g. Lost in mail, misprinted, or wrong payee" : "Reason for reversing entry"}
            value={reason}
            onChange={(e) => setReason(e.target.value)}
            required
            data-testid="void-confirm-reason-input"
          />
        </div>
      </form>
    </DrawerModal>
  );
}
