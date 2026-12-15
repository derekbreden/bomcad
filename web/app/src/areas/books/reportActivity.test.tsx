import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { jsonResp, renderLive } from "../../test/liveView";
import { ReportsCpaView } from "./ReportsCpaView";
import { ScheduleFEntries } from "./components/ScheduleFEntries";
import * as downloads from "./components/booksExportUtils";
import orchard from "./cedarRidge.json";

const day = { from: "2026-12-07", to: "2026-12-07" };
const check = orchard.register.find(e => e.reference === "CHK-1418")!;
const bill = orchard.otherEntries.find(e => e.lines.some(l => l.account === "6260"))!;
const seeds = { line: "26", accountCode: "6260", accountName: "Seeds & Plants", amount: 3450 };

describe("Report activity", () => {
  afterEach(() => {
    localStorage.clear();
    vi.restoreAllMocks();
  });

  it("shows the settling check with the earlier bill on a cash report and scopes ledger lines to the same dates", async () => {
    const queries: URLSearchParams[] = [];
    const activity: unknown[] = [];
    const csv = vi.spyOn(downloads, "exportRowsToCsv").mockImplementation(() => {});
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = new URL(String(input), "http://localhost");
      const ok = (data: unknown) => jsonResp({ ok: true, data });
      if (url.pathname.endsWith("/finance/schedule-f")) return ok(orchard.report.cash);
      if (url.pathname.endsWith("/books.reports.account_activity")) {
        activity.push(JSON.parse(String(init?.body)));
        return ok([{ entry: check, amount: "3450.00", sources: [{ entry: bill, amount: "3450.00" }] }]);
      }
      if (url.pathname.endsWith("/finance/journal")) {
        queries.push(url.searchParams);
        return ok({ total: 1, entries: [check] });
      }
      return ok({});
    });
    localStorage.setItem("bomcad.books.reportPeriod.orchard", JSON.stringify(day));
    renderLive("orchard", "ag_farm", <ReportsCpaView />);
    fireEvent.click(await screen.findByRole("button", { name: "Seeds & Plants" }));
    const drawer = within(screen.getByTestId("schedule-f-entries"));
    expect(await drawer.findByText(/Dec 7, 2026 · Check #1418/)).toBeVisible();
    expect(drawer.getByText(/Cover crop seed & spring/)).toBeVisible();
    expect(activity).toEqual([{ ...day, account: "6260", basis: "cash" }]);
    fireEvent.keyDown(document, { key: "Escape" });
    fireEvent.click(screen.getByTestId("tab-general-ledger"));
    await screen.findByTestId("gl-expand-" + check.id);
    expect(queries[0].get("from")).toBe(day.from);
    expect(queries[0].get("to")).toBe(day.to);
    expect(screen.queryByLabelText("General Ledger start date")).toBeNull();
    fireEvent.click(screen.getByTestId("gl-export-csv-btn"));
    expect(csv.mock.calls[0][0]).toContain("2026-12-07-to-2026-12-07");
    const rows = csv.mock.calls[0][2];
    expect(rows.map(r => r.slice(5, 7))).toEqual([["2100", "Accounts Payable"], ["1100", "Farm Checking"]]);
    expect(rows.map(r => r.slice(8, 10))).toEqual([["3450.00", "0"], ["0", "3450.00"]]);
    fireEvent.click(screen.getByTitle("Choose custom report date range"));
    fireEvent.change(screen.getByLabelText("Report start date"), { target: { value: "2026-12-09" } });
    expect(screen.getByTestId("gl-print-btn")).toBeDisabled();
    expect(screen.getByTestId("gl-export-csv-btn")).toBeDisabled();
    fireEvent.change(screen.getByLabelText("Report end date"), { target: { value: "2026-12-09" } });
    await waitFor(() => expect(queries.at(-1)?.get("from")).toBe("2026-12-09"));
    expect(queries.at(-1)?.get("to")).toBe("2026-12-09");
  });

  it("exports every ledger page for the selected period without requiring Load More", async () => {
    const csv = vi.spyOn(downloads, "exportRowsToCsv").mockImplementation(() => {});
    vi.spyOn(globalThis, "fetch").mockImplementation(async input => {
      const url = new URL(String(input), "http://localhost");
      if (!url.pathname.endsWith("/finance/journal")) return jsonResp({ ok: true, data: {} });
      const id = url.searchParams.get("offset") === "1" ? "last" : "first";
      return jsonResp({ ok: true, data: { total: 2, entries: [{ ...check, id }] } });
    });
    renderLive("orchard", "ag_farm", <ReportsCpaView />);
    fireEvent.click(await screen.findByTestId("tab-general-ledger"));
    await screen.findByTestId("gl-load-more-btn");
    fireEvent.click(screen.getByTestId("gl-export-csv-btn"));
    await waitFor(() => expect(csv).toHaveBeenCalledOnce());
    expect(csv.mock.calls[0][2].map(r => r[1])).toEqual(["first", "first", "last", "last"]);
  });

  it("matches the trial report dates and basis while retaining the earlier source for an in-period payment", async () => {
    const nextYear = { ...check, id: "next year", date: "2027-01-02", reference: "CHK-9999", lines: bill.lines };
    const sample = { ...orchard, register: [nextYear, ...orchard.register] };
    const view = (basis: "cash" | "accrual", dates = day) =>
      renderLive("orchard", "ag_farm", <ScheduleFEntries sample={sample} dates={dates} basis={basis} trace={seeds} onClose={() => {}} />);
    const cash = view("cash", orchard.report.cash);
    const panel = screen.getByTestId("schedule-f-entries");
    expect(panel).toHaveTextContent("Check #1418");
    expect(panel).toHaveTextContent("Original entry · Dec 4");
    expect(panel).not.toHaveTextContent("9999");
    cash.unmount();
    const accrual = view("accrual", orchard.report.accrual);
    expect(screen.getByTestId("schedule-f-entries")).toHaveTextContent("Dec 4, 2026");
    expect(screen.getByTestId("schedule-f-entries")).not.toHaveTextContent("Check #1418");
    accrual.unmount();
    view("cash");
    expect(screen.getByTestId("schedule-f-entries")).toHaveTextContent("1 entry · Dec 7, 2026");
  });
});
