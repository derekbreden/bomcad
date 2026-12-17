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
