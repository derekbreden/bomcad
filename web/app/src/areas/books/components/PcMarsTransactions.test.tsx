import { afterEach, describe, expect, it, vi } from "vitest";
import { fireEvent, screen, within } from "@testing-library/react";
import { jsonResp, renderLive } from "../../../test/liveView";
import { formatCheckbookRef } from "./booksExportUtils";
import { QuickBooksImportModal } from "./QuickBooksImportModal";

describe("PcMars review", () => {
  afterEach(() => { vi.restoreAllMocks(); });

  function open() {
    const entries = Array.from({ length: 13 }, (_, i) => ({
      date: "2025-10-05",
      entry_id: "farm-" + i,
      description: "West Branch Co-op",
      reference: String(i).padStart(4, "0"),
      account_code: "6190",
      account_name: "Gasoline, Diesel & Oil",
      bank_change: "-25.00",
      already_posted: i !== 12,
    }));
    vi.spyOn(globalThis, "fetch").mockImplementation(async (_, init) => {
      const { commit, filename } = JSON.parse(String(init?.body));
      const bad = filename === "bad.csv";
      return jsonResp({ ok: true, data: {
        source_format: "pcmars_csv", transactions: entries.length, accounts_mapped: 2,
        preview_entries: entries, committed: false, journals_persisted: 0, balanced: true,
        tied_out_to_source: !bad, errors: commit ? ["A posting date is locked"] : [],
        trial_balance_debits: "325.00", trial_balance_credits: "325.00",
      } });
    });
    renderLive("creek-farm", "ag_farm", <QuickBooksImportModal open onClose={() => {}} />);
    return async (name: string) => {
      const file = new File(["Date,Account,Amount"], name, { type: "text/csv" });
      Object.defineProperty(file, "text", { value: async () => "Date,Account,Amount" });
      fireEvent.change(await screen.findByTestId("books-pcmars-file-input"), { target: { files: [file] } });
      return within(await screen.findByTestId("books-qb-dry-run-summary"));
    };
  }

  it("counts only new rows toward the change and exposes the source references beyond the first page", async () => {
    const choose = open();
    const review = await choose("farm.csv");
    expect(review.getByText("Transactions in file").nextElementSibling).toHaveTextContent("13");
    expect(review.getByText("Already in your books").nextElementSibling).toHaveTextContent("12");
    expect(review.getByText("Net change to post").nextElementSibling).toHaveTextContent("−$25.00");
    expect(review.getAllByText("Already posted")).toHaveLength(12);
    fireEvent.click(review.getByRole("button", { name: "Next" }));
    expect(review.getByText("0012")).toBeVisible();
    expect(review.queryByText("Already posted")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Import 1 new transaction" }));
    expect(await review.findByText("A posting date is locked")).toBeVisible();
    expect(screen.getByTestId("books-qb-commit-btn")).toBeDisabled();
    expect(screen.queryByText("Open the checkbook")).toBeNull();
    expect(screen.queryByText(/Imported your/)).toBeNull();
  });

  it("replaces the old review and refuses an export whose source totals disagree", async () => {
    const choose = open();
    await choose("farm.csv");
    expect(screen.getByTestId("books-qb-commit-btn")).toBeEnabled();
    const review = await choose("bad.csv");
    expect(review.getByRole("heading")).toHaveTextContent("Check bad.csv");
    expect(review.queryByText(/farm.csv/)).toBeNull();
    expect(screen.getByTestId("books-qb-commit-btn")).toBeDisabled();
  });

  it("keeps real references verbatim without exposing internal IDs", () => {
    expect(formatCheckbookRef("PCMARS:0012")).toBe("0012");
    expect(formatCheckbookRef("PCMARS:DEP003")).toBe("DEP003");
    expect(formatCheckbookRef("PCMARS:")).toBe("—");
    expect(formatCheckbookRef("LOAN-PAY:LPAY-CRO-001")).toBe("—");
  });
});
