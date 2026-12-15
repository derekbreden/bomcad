import { describe, expect, it } from "vitest";
import type { JournalEntryView } from "../../types/domain";
import seed from "./cedarRidge.json";
import { addOrchardDeposit } from "./sampleBooks";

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
  it("carries a dated deposit and its fee into later balances and both annual reports", () => {
    const updated = addOrchardDeposit(seed, deposit);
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

  it("keeps incomplete or out-of-year deposits out of the sample", () => {
    expect(() => addOrchardDeposit(seed, { ...deposit, date: "2027-01-01" })).toThrow(/sample year/);
    expect(() => addOrchardDeposit(seed, { ...deposit, account_delta: "10.00" })).toThrow(/must match/);
    expect(() => addOrchardDeposit(seed, { ...deposit, lines: deposit.lines.slice(0,2) })).toThrow(/must match/);
  });
});
