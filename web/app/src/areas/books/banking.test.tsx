import { cleanup, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { jsonResp, renderLive } from "../../test/liveView";
import { BankingReconView } from "./BankingReconView";
import { bomcadApi } from "../../api/client";
import { findBankRecord } from "./components/checkbookRecords";

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

it("one statement follows the account through the register, feed and check-off form", async () => {
  const check = (name: string, id: string, cleared_on?: string) => ({
    id, date: "2026-05-15", reference: id, description: name, cleared_on,
    is_reversed: false, account_delta: "-25.00", running_balance: "975.00",
    total_debit: "25.00", total_credit: "25.00",
    lines: [
      { account: "6210", account_name: "Supplies", debit: "25.00", credit: "0.00", memo: name },
      { account: "1100", account_name: "Checking", debit: "0.00", credit: "25.00", memo: name },
    ],
  });
  const toggles: unknown[] = [];
  vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
    const url = new URL(String(input), location.origin);
    const reply = (data: unknown) => jsonResp({ ok: true, data });
    if (url.pathname.endsWith("books.accounts.list")) {
      return reply([{ code: "1100", name: "Orchard Checking", role: "bank", active: true }]);
    }
    if (url.pathname.endsWith("/finance/journal")) {
      return reply({
        account: "1100", opening_balance: "1000", closing_balance: "950", total: 2,
        entries: [check("Print shop", "CHK-1419", "2026-05-18"), check("Valve repair", "CHK-1420")],
      });
    }
    if (url.pathname.endsWith("reconcile.paper_toggle")) {
      toggles.push(JSON.parse(String(init?.body)));
      return reply({});
    }
    if (url.pathname.endsWith("reconcile.paper_status")) {
      const amount = JSON.parse(String(init?.body)).ending_balance ?? "900.00";
      const rows = [
        { journal_entry_id: "utility", date: "2026-05-18", description: "Meter", amount: "-25", bank_match: true, cleared: true },
        { journal_entry_id: "repair", date: "2026-05-19", description: "Valve repair", amount: "-25", cleared: !!toggles.length },
      ];
      return reply({
        opening_cleared_balance: "975.00", cleared_balance: toggles.length ? "925.00" : "950.00",
        ending_balance: amount, books_balance: "925.00",
        difference: String((toggles.length ? 925 : 950) - Number(amount)),
        cleared_entry_ids: rows.filter((row) => row.cleared).map((row) => row.journal_entry_id),
        all_entries: rows, uncleared_entries: rows.filter((row) => !row.cleared),
        is_completed: false, is_balanced: false,
      });
    }
    return reply([]);
  });
  renderLive("orchard", "ag_farm", <BankingReconView />);
  const register = () => screen.getByTestId("checkbook-register-table");
  await waitFor(() => expect(register()).toHaveTextContent("Print shop"));
  const accounts = within(screen.getByTestId("banking-account-select")).getAllByRole("option");
  expect(accounts.map(o => o.textContent)).toEqual(["Orchard Checking (1100)"]);
  fireEvent.click(screen.getByText("Uncleared"));
  expect(register()).not.toHaveTextContent("Print shop");
  expect(register()).toHaveTextContent("Valve repair");

  for (const tab of ["tab-paper-reconcile", "tab-bank-feed-recon", "tab-paper-reconcile", "tab-checkbook-register", "tab-paper-reconcile"]) {
    fireEvent.click(screen.getByTestId(tab));
    expect(screen.queryAllByTestId("paper-reconcile-panel")).toHaveLength(tab === "tab-paper-reconcile" ? 1 : 0);
  }
  const paper = within(screen.getByTestId("paper-reconcile-panel"));
  const end = paper.getByTestId("paper-recon-ending-input");
  await waitFor(() => expect(end).toHaveValue("900.00"));
  fireEvent.change(end, { target: { value: "960.00" } });
  await waitFor(() => expect(paper.getByTestId("paper-recon-difference")).toHaveTextContent("-$10.00"));
  const [matched, open] = paper.getAllByRole("checkbox");
  expect(matched).toBeChecked();
  expect(matched).toBeDisabled();
  fireEvent.click(open);
  await waitFor(() => expect(paper.getByTestId("paper-recon-difference")).toHaveTextContent("-$35.00"));
  expect(toggles).toEqual([expect.objectContaining({ journal_entry_id: "repair", ending_balance: "960.00", cleared: true })]);
  expect(end).toHaveValue("960.00");
});

it("looks past similar IDs in another page and checks the account against the journal lines", async () => {
  const entry = {
    id: "PAY-81", date: "2023-04-01", reference: "81", description: "Rental",
    is_reversed: true, total_debit: "25.00", total_credit: "25.00",
    lines: [{ account: "1137", account_name: "Market", debit: "0.00", credit: "25.00", memo: "Rental" }],
  };
  const search = vi.spyOn(bomcadApi, "getFinanceJournal")
    .mockResolvedValueOnce({ entries: [{ ...entry, id: "PAY-810" }, { ...entry, id: "pay-81" }], total: 3 })
    .mockResolvedValue({ entries: [entry], total: 3 });
  const find = (account: string) => findBankRecord("field", "SHOP", { kind: "register", id: entry.id, account },
    ["1100", "1137"], new AbortController().signal);
  expect(await find("1137")).toEqual({ kind: "register", account: "1137", entry });
  expect(search).toHaveBeenLastCalledWith("field", expect.objectContaining({
    company: "SHOP", q: "PAY-81", account: "1137", offset: 2, include_reversed: true,
  }));
  expect(await find("1100")).toBeNull();
  expect(await find("1138")).toBeNull();
  expect(search).toHaveBeenCalledTimes(3);
});
