import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeAll, beforeEach, expect, it, vi } from "vitest";
import { readWorkInput } from "../../kept/open";
import { sheetPdf } from "../../kept/sheet";
import { keptWorkOf } from "../../kept/store";
import { newWork } from "../../kept/work";
import { peekNavHint } from "../../lib/navHints";
import { FrameContext } from "../../receive/frame";
import { BankCheckReceiver } from "./BankCheckReceiver";
import { bankChecks, checkSheet, isoDate, type BankCheck } from "./bankCheckWork";
import { BankFileReview } from "./BankFileReview";

const navigate = vi.fn();
vi.mock("../../state/AppStateContext", () => ({
  useAppState: () => ({ activeTenant: "shop", activeCompany: "WEST", liveAuthenticated: true, navigate }),
}));

beforeAll(async () => {
  const worker = "pdfjs-dist/legacy/build/pdf.worker.mjs";
  Object.assign(globalThis, { pdfjsWorker: await import(/* @vite-ignore */ worker) });
});

beforeEach(async () => {
  window.history.replaceState(null, "", "/bank-file-check/");
  await new Promise<void>(resolve => {
    const request = indexedDB.deleteDatabase("bomcad-kept");
    request.onsuccess = request.onerror = request.onblocked = () => resolve();
  });
});

const check: BankCheck = {
  bank: { name: "December statement.csv", rows: [
    { date: "12/07/2026", reference: "402", description: "Cable", amount: "-127.40" },
    { date: "12/16/2026", reference: "", description: "Service fee", amount: "-5.00" },
  ] },
  register: { name: "Checkbook.csv", rows: [
    { date: "2026-12-06", reference: "402", description: "Cable", amount: "-127.40" },
    { date: "2026-12-12", reference: "403", description: "Hardware", amount: "-48.10" },
  ] },
};

it("compares the two files, keeps the check and shows it again after the tab closes", async () => {
  const first = render(<BankFileReview />);
  const csv = (name: string, rows: string[]) =>
    new File(["Date,Check Number,Description,Amount\n" + rows.join("\n")], name, { type: "text/csv" });
  fireEvent.change(await screen.findByLabelText("Bank statement · CSV or Excel"), { target: { files: [
    csv("December statement.csv", ["12/07/2026,402,Cable,-127.40", "12/16/2026,,Service fee,-5.00"]),
  ] } });
  fireEvent.change(screen.getByLabelText("Check register · CSV or Excel"), { target: { files: [
    csv("Checkbook.csv", ["2026-12-06,402,Cable,-127.40", "2026-12-12,403,Hardware,-48.10"]),
  ] } });
  fireEvent.submit(screen.getByRole("button", { name: "Compare files" }).closest("form")!);
  expect(await screen.findByRole("heading", { name: "Bank rows to review (1)" })).toBeVisible();
  await waitFor(async () => expect((await keptWorkOf(bankChecks))[0]?.draft).toEqual(check));
  expect(await screen.findByRole("button", { name: "Download PDF" }, { timeout: 20_000 })).toBeEnabled();
  first.unmount();

  render(<BankFileReview />);
  expect(await screen.findByRole("heading", { name: "Register rows to review (1)" })).toBeVisible();
  expect(screen.getByText("Open in your workspace")).toBeVisible();
}, 30_000);

it("opens the check again from its PDF, which carries the rows and no link to them", async () => {
  const work = newWork(bankChecks, check);
  const pdf = await sheetPdf(checkSheet(work), bankChecks, work);
  const bytes = new Uint8Array(await new File([pdf], "rows.pdf").arrayBuffer());
  expect(new TextDecoder("latin1").decode(bytes)).not.toContain("#work=");
  expect(await readWorkInput(new File([bytes], "Rows to review.pdf", { type: "application/pdf" }), [bankChecks])).toEqual(work);
}, 30_000);

it("imports the statement's rows into the chosen bank account and opens its feed", async () => {
  expect(isoDate("12/7/26")).toBe("2026-12-07");
  expect(isoDate("2026-02-30")).toBe("");
  const work = newWork(bankChecks, check);
  const calls: { path: string; body: Record<string, unknown> }[] = [];
  vi.stubGlobal("fetch", vi.fn(async (url: string, options?: RequestInit) => {
    const path = String(url).split("?")[0];
    calls.push({ path, body: options?.body ? JSON.parse(String(options.body)) : {} });
    const data = path.endsWith("/books.accounts.list")
      ? [{ code: "1100", name: "Operating checking", role: "bank", active: true }, { code: "6100", name: "Supplies", role: "expense" }]
      : { imported_count: 2 };
    return new Response(JSON.stringify({ ok: true, data }), { headers: { "Content-Type": "application/json" } });
  }));
  const finish = vi.fn();
  render(<QueryClientProvider client={new QueryClient()}>
    <FrameContext.Provider value={{ title: "Bring in a bank check", subtitle: "Marigold", close: vi.fn(), chooser: null }}>
      <BankCheckReceiver work={work} files={[]} tenant="shop" company={{ code: "WEST", name: "Marigold", currency: "USD" }} finish={finish} />
    </FrameContext.Provider>
  </QueryClientProvider>);
  expect(await screen.findByRole("combobox", { name: "Bank account" })).toHaveValue("1100");
  fireEvent.click(screen.getByRole("button", { name: "Import 2 bank rows" }));
  await waitFor(() => expect(finish).toHaveBeenCalled());
  expect(calls.find(call => call.path.endsWith("/books.statements.import"))?.body).toMatchObject({
    company: "WEST", account_code: "1100", source_label: "December statement.csv",
    lines: [
      { date: "2026-12-07", description: "Cable", amount: "-127.40", check_number: "402" },
      { date: "2026-12-16", description: "Service fee", amount: "-5.00" },
    ],
  });
  expect(peekNavHint("bomcad.books.bankAccount")).toBe("1100");
  expect(navigate).toHaveBeenCalledWith("books.banking");
});
