import { expect, it } from "vitest";
import { readTable } from "../../lib/table/table";
import { compareBankFiles, readBankFile } from "./bankFileComparison";

it("pairs the one confirmed reference and leaves equal amounts with ambiguous references for review", () => {
  const headers = "Date,Check Number,Amount,Description\n";
  const bank = readBankFile(readTable(headers + [
    '12/14,00402,($127.40),"Cable, outlets"',
    "12/15,909,-127.40,Another check",
    "12/16,909,-127.40,Another check",
    "12/16,,-127.40,Cash",
  ].join("\n")), "Statement");
  const register = readBankFile(readTable(headers + [
    "12/06,401,-127.40,Different check",
    "12/07,402,-127.40,Cable",
    "12/12,909,-127.40,Another check",
    "12/14,,127.40,Deposit",
  ].join("\n")), "Register");
  const reviewed = compareBankFiles(bank, register);
  expect(reviewed.pairs).toEqual([[bank[0], register[1]]]);
  expect(reviewed.pairs[0][0].description).toBe("Cable, outlets");
  expect(reviewed.bank).toEqual(bank.slice(1));
  expect(reviewed.register).toEqual([register[0], register[2], register[3]]);
});

it("stops on a malformed amount instead of reporting a partial comparison", () => {
  expect(() => readBankFile(readTable("Date,Amount\n12/16,1.123"), "Bank export")).toThrow(/Bank export, row 2/);
});

it("finds the columns under the lines a bank prints above them and names the sheet's own row", () => {
  const statement = "Checking ****1234\nFrom 12/01 to 12/31\n\nPosting Date,Amount,Check Number\n12/14,-127.40,402\n\n";
  expect(readBankFile(readTable(statement + "12/15,-9.00,403"), "Bank export")).toEqual([
    { date: "12/14", reference: "402", description: "", amount: -12740n },
    { date: "12/15", reference: "403", description: "", amount: -900n },
  ]);
  expect(() => readBankFile(readTable(statement + "12/15,oops,403"), "Bank export")).toThrow("Bank export, row 7 needs");
});

it.each([
  ["Payment", "Deposit"],
  ["Debit", "Credit"],
  ["Debit Amount ($)", "Credit Amount ($)"],
  ["Withdrawals", "Deposits"],
  ["Money Out", "Money In"],
])("takes money out of %s and money in from %s, in either column order", (out, incoming) => {
  const rows = readBankFile(readTable([
    `Post Date,Num,Payee,${incoming},${out},Balance`,
    '11/12,1046,South,"$1,052.30",0,2222',
    "11/13,1047,West,0.00,93.50,2128.50",
    "11/14,1048,East,,186.40,1942.10",
    "11/15,,North,12.50,,1954.60",
  ].join("\n")), "Checking");
  expect(rows.map(row => row.amount)).toEqual([105230n, -9350n, -18640n, 1250n]);
  expect(rows[1]).toMatchObject({ date: "11/13", reference: "1047", description: "West" });
});

it.each(["", ",0", "0,0.00", "4,4", "1,2", "-4,", ",($4)", "3,x", "x,3", "0,1.123"])(
  "names the original row when a split amount is ambiguous or missing (%s)", cells => {
    const table = readTable("November\nDate,Debit,Credit\n11/11,10,\n\n11/12," + cells);
    expect(() => readBankFile(table, "Register")).toThrow(/Register, row 5 .*Debit.*Credit/);
  });

it.each(["Payment", "Credit", "Amount,Deposit,Payment", "Debit,Credit,Payment", "Amount,Amount USD", "Num,Check #,Amount"])(
  "asks for unambiguous columns before comparing Date,%s", headers => {
    expect(() => readBankFile(readTable("Date," + headers + "\n11/14,10"), "Checking")).toThrow(/Checking .*columns?/);
  });

it("keeps repeated references, placeholders, payment methods and opposite signs on both review lists", () => {
  const bank = readBankFile(readTable("Date,Check #,Amount\n11/11,002,-10\n11/12,2,-12\n11/13,0000,20\n11/14,3,22\n11/15,ACH,-8"), "Checking");
  const register = readBankFile(readTable("Date,Num,Payment,Deposit\n11/10,2,10\n11/13,0,,20\n11/14,3,22\n11/15,ACH,8"), "Register");
  expect(compareBankFiles(bank, register)).toEqual({ pairs: [], bank, register });
});

it("stops when the type of transaction contradicts the sign on the amount", () => {
  const bank = readTable("Post Date,Details,Amount,Description\n11/13,DEBIT,42,Supply");
  expect(() => readBankFile(bank, "Bank")).toThrow(/Bank, row 2 .*conflicts/);
});
