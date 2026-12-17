import { describe, expect, it } from "vitest";
import type { JournalEntryView } from "../../types/domain";
import seed from "./cedarRidge.json";
import { postOrchardEntry } from "./sampleBooks";

const deposit: JournalEntryView = {
  id: "DEP-127", date: "2026-12-10", description: "Oak Valley Grain", reference: "DEP-127",
  total_credit: "425.00", total_debit: "425.00", account_delta: "420.75", is_reversed: false,
  lines: [
    { account: "1100", account_name: "Farm Checking", debit: "420.75", credit: "0", memo: "" },
    { account: "4120", account_name: "Grain & Crop Sales", debit: "0", credit: "425.00", memo: "" },
    { account: "6320", account_name: "Commodity Checkoff Fees", debit: "4.25", credit: "0", memo: "" },
  ],
};

describe("Cedar Ridge checkbook", () => {
  it("ties each recorded bank match to a cleared entry in the same account", () => {
    for (const line of seed.bankFeed.lines) {
      const account = seed.accounts.find(account => account.code === line.account_code);
      const entry = seed.register.find(entry => entry.id === line.matched_journal_id);
      expect(account?.role).toBe("bank");
      expect(line.date <= seed.bankFeed.statementDate).toBe(true);
      expect(line.status).toBe("matched");
      expect(entry).toMatchObject({ account_delta: line.amount, cleared_on: line.date });
      const posting = entry?.lines.find(posting => posting.account === line.account_code);
      expect(posting && (Number(posting.debit) - Number(posting.credit)).toFixed(2)).toBe(line.amount);
    }
  });

  it("carries a dated deposit and its fee into later balances and both annual reports", () => {
    const updated = postOrchardEntry(seed, deposit);
    expect(updated.register[0].running_balance).toBe("59174.80");
    expect(updated.register[2]).toMatchObject({ id: deposit.id, running_balance: "59047.35" });
    expect(updated.register[3]).toEqual(seed.register[2]);
    expect(seed.register[0].running_balance).toBe("58754.05");
    for (const statement of Object.values(updated.report)) {
      const cash = statement.basis === "cash";
      expect(statement.gross_farm_income_line_9).toBe(cash ? "24508.00" : "34328.00");
      expect(statement.total_farm_expenses_line_33).toBe(cash ? "6214.82" : "9884.82");
      expect(statement.net_farm_profit_line_34).toBe(cash ? "18293.18" : "24443.18");
      expect(statement.part_i_income.find((l) => l.line === "3a")?.amount).toBe("2400.00");
    }
  });

  it("subtracts a feed check from the balance and includes it on line 16", () => {
    const payment: JournalEntryView = {
      id: "CHK-1420", date: "2026-12-15", description: "Feed purchase", reference: "CHK #1420",
      total_debit: "125.00", total_credit: "125.00", account_delta: "-125.00", is_reversed: false,
      lines: [
        { account: "1100", account_name: "Farm Checking", debit: "0.00", credit: "125.00", memo: "Check #1420" },
        { account: "6160", account_name: "Feed Purchased", debit: "125.00", credit: "0.00", memo: "Feed purchase" },
      ],
    };
    const updated = postOrchardEntry(seed, payment);
    expect(updated.register[0]).toMatchObject({ id: payment.id, running_balance: "58629.05" });
    expect(updated.report.cash.total_farm_expenses_line_33).toBe("6335.57");
    for (const report of Object.values(updated.report)) {
      expect(report.part_ii_expenses.find((row) => row.line === "16")?.amount).toBe("125.00");
    }
  });

  it("records a mixed check in full and reports only its farm expense", () => {
    const household = {
      account: "3300", account_name: "Owner's Draw / Household", debit: "25.00", credit: "0.00", memo: "Household purchases",
    };
    const payment: JournalEntryView = {
      id: "CHK-1421", date: "2026-12-15", description: "Farm store", reference: "CHK #1421",
      total_debit: "150.00", total_credit: "150.00", account_delta: "-150.00", is_reversed: false,
      lines: [
        { account: "1100", account_name: "Farm Checking", debit: "0.00", credit: "150.00", memo: "Check #1421" },
        { account: "6160", account_name: "Feed Purchased", debit: "125.00", credit: "0.00", memo: "Feed purchase" },
        household,
      ],
    };
    const updated = postOrchardEntry(seed, payment);
    expect(updated.register[0]).toMatchObject({ id: payment.id, running_balance: "58604.05", lines: payment.lines });
    expect(updated.report.cash.total_farm_expenses_line_33).toBe("6335.57");
    for (const report of Object.values(updated.report)) {
      expect(report.part_ii_expenses.find((row) => row.line === "16")?.amount).toBe("125.00");
    }
    expect(() => postOrchardEntry(seed, {
      ...payment, lines: [...payment.lines.slice(0, 2), { ...household, account: "9999" }],
    })).toThrow(/category included/);
  });

  it("keeps incomplete or out-of-year entries out of the sample", () => {
    expect(() => postOrchardEntry(seed, { ...deposit, date: "2027-01-01" })).toThrow(/sample year/);
    expect(() => postOrchardEntry(seed, { ...deposit, account_delta: "10.00" })).toThrow(/must match/);
    expect(() => postOrchardEntry(seed, { ...deposit, lines: deposit.lines.slice(0,2) })).toThrow(/must match/);
  });
});
