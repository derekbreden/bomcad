import { afterEach, describe, expect, it, vi } from "vitest";
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { clearOfflineQueue } from "./offline/queue";
import { App } from "./App";

function renderApp() {
  const qc = new QueryClient({
    defaultOptions: { queries: { retry: false } },
  });
  return render(
    <QueryClientProvider client={qc}>
      <App />
    </QueryClientProvider>,
  );
}

describe("Bomcad Unified Web App (Engineering · Operations · Books)", () => {
  afterEach(async () => {
    vi.restoreAllMocks();
    localStorage.clear();
    await clearOfflineQueue();
  });

  it("renders unified 3-level hierarchy, zero in-app AI crutches, and 2x2 theme/density matrix", () => {
    vi.spyOn(globalThis, "fetch").mockRejectedValue(new Error("offline preview"));
    renderApp();

    // Level 1 Area Switcher
    expect(screen.getByRole("tab", { name: /Engineering/i })).toBeInTheDocument();
    expect(screen.getByRole("tab", { name: /Operations/i })).toBeInTheDocument();
    expect(screen.getByRole("tab", { name: /Books/i })).toBeInTheDocument();

    // Always-on Right-Side Properties Inspector (ZERO AI crutches!)
    expect(screen.getByTestId("properties-inspector")).toBeInTheDocument();
    expect(document.body.textContent).not.toMatch(/Ask your agent/i);
    expect(document.body.textContent).not.toMatch(/Copy Pick/i);
    expect(document.body.textContent).not.toMatch(/Revision requests/i);

    // Toggle 2x2 Dense + Dark
    fireEvent.click(screen.getByRole("button", { name: /^Dense$/i }));
    fireEvent.click(screen.getByRole("button", { name: /Dark theme/i }));
    expect(document.documentElement.dataset.density).toBe("dense");
    expect(document.documentElement.dataset.theme).toBe("dark");
    expect(localStorage.getItem("bomcad.density")).toBe("dense");
    expect(localStorage.getItem("bomcad.theme")).toBe("dark");
  });

  it("exterminates P&L em-dash bug and renders full expanded Balance Sheet (2050, 2200, 2230, 2250, 2310, 2400, 2500, 3300)", () => {
    vi.spyOn(globalThis, "fetch").mockRejectedValue(new Error("offline preview"));
    renderApp();

    // Default view is Books -> Reports & CPA; verify dynamic line-by-line OpEx has real dollar amounts (zero em-dash!)
    const opexRow = screen.getByTestId("pnl-total-opex");
    expect(opexRow.textContent).toContain("$113,450.00");
    expect(opexRow.textContent).not.toContain("—");

    // Toggle Cash basis and verify live recalculation
    fireEvent.click(screen.getByTestId("basis-cash-btn"));
    expect(screen.getByTestId("pnl-total-opex").textContent).toContain("$111,875.00");

    // Switch to Full Expanded Balance Sheet — verify mathematically balanced on BOTH Cash & Accrual!
    fireEvent.click(screen.getByRole("button", { name: /Balance Sheet/i }));
    const bs = screen.getByTestId("balance-sheet-statement");
    expect(bs.textContent).toContain("Balanced: Assets == Liabilities + Equity");
    for (const code of ["1510", "1590", "2050", "2200", "2230", "2250", "2310", "2400", "2500", "3000", "3300"]) {
      expect(bs.textContent).toContain(code);
    }

    fireEvent.click(screen.getByTestId("basis-accrual-btn"));
    expect(screen.getByTestId("balance-sheet-statement").textContent).toContain(
      "Balanced: Assets == Liabilities + Equity",
    );

    // Clicking a GL line updates the Always-On Right-Side Properties Inspector
    fireEvent.click(within(bs).getByText("2230"));
    expect(screen.getByTestId("inspector-record-id")).toHaveTextContent("GL-2230");
  });

  it("supports 1-click Friday Batch Invoicing across all 42 recurring properties and fail-closed CoC in Operations", async () => {
    vi.spyOn(globalThis, "fetch").mockRejectedValue(new Error("offline preview"));
    renderApp();

    // Books -> Money In -> Friday Batch Invoice (42 properties)
    fireEvent.click(screen.getByRole("button", { name: /Money In/i }));
    const batchBtn = screen.getByTestId("friday-batch-invoice-btn");
    expect(batchBtn.textContent).toContain("42");
    fireEvent.click(batchBtn);
    fireEvent.click(screen.getByTestId("confirm-friday-batch-btn"));
    await waitFor(() => {
      expect(screen.getByTestId("friday-batch-invoice-btn")).toBeDisabled();
    });

    // Switch to Operations -> Quality & Certs -> verify COC_EVIDENCE_MISSING is never faked
    fireEvent.click(screen.getByRole("tab", { name: /Operations/i }));
    fireEvent.click(screen.getByRole("button", { name: /Quality & Certs/i }));
    expect(screen.getByTestId("coc-evidence-missing-badge")).toHaveTextContent(
      "COC_EVIDENCE_MISSING",
    );

    // Pending Review -> 1-Click Batch Approve
    fireEvent.click(screen.getByRole("button", { name: /Pending Review/i }));
    const approveBtn = screen.getByTestId("batch-approve-btn");
    expect(approveBtn.textContent).toContain("Batch Approve (3)");
    fireEvent.click(approveBtn);
    await waitFor(() => {
      expect(screen.getByTestId("batch-approve-btn")).toBeDisabled();
    });
  });

  it("logs offline field service visits into IndexedDB and shows honest 'Offline · 1 queued' badge", async () => {
    vi.spyOn(globalThis, "fetch").mockRejectedValue(new Error("offline"));
    const onLineSpy = vi.spyOn(window.navigator, "onLine", "get").mockReturnValue(false);
    renderApp();

    fireEvent.click(screen.getByRole("button", { name: /Money In/i }));
    fireEvent.click(screen.getByRole("button", { name: /Offline Field Visits/i }));
    fireEvent.change(screen.getByLabelText(/Property Notes/i), {
      target: { value: "Mowed North 40 perimeter offline" },
    });
    fireEvent.click(screen.getByRole("button", { name: /Queue Visit Offline/i }));

    await waitFor(() => {
      expect(screen.getByTestId("offline-status-badge")).toHaveTextContent("Offline · 1 queued");
    });

    onLineSpy.mockRestore();
  });

  it("opens Create Company / Tenant modal with all 6 Business Profiles", () => {
    vi.spyOn(globalThis, "fetch").mockRejectedValue(new Error("offline preview"));
    renderApp();

    fireEvent.click(screen.getByRole("button", { name: /Create Company or Tenant/i }));
    const dialog = screen.getByRole("dialog", { name: /Create Company or Tenant/i });
    expect(dialog.textContent).toContain("Farm / Agriculture (Schedule F)");
    expect(dialog.textContent).toContain("Local Service");
    expect(dialog.textContent).toContain("General SMB");
    expect(dialog.textContent).toContain("Hardware / D2C Maker");
    expect(dialog.textContent).toContain("CNC Job Shop");
    expect(dialog.textContent).toContain("Enterprise Multi-Plant Manufacturing");
  });
});
