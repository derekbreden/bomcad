import { afterEach, describe, expect, it, vi } from "vitest";
import { fireEvent, screen, waitFor } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { render } from "@testing-library/react";

import { bomcadApi } from "../../../api/client";
import type { WorkspaceVerificationReport } from "../../../types/domain";
import { VerifyBooksDrawer } from "./VerifyBooksDrawer";

const PASSING_REPORT: WorkspaceVerificationReport = {
  passed: true,
  company_code: "US01",
  company_name: "Cedar Ridge Fabrication",
  currency: "USD",
  verified_at: "2026-04-15T18:30:00Z",
  bomcad_version: "2.4.44",
  event_count: 148,
  latest_seq: 148,
  closed_periods: ["2026-01", "2026-02", "2026-03"],
  audit_digest_sha256: "a1b2c3d4e5f60718293a4b5c6d7e8f901234567890abcdef1234567890abcdef",
  checks: [
    {
      id: "journals",
      label: "Journal entries",
      passed: true,
      summary: "42 entries balanced across USD",
      count: 42,
      issues: [],
    },
    {
      id: "trial_balance",
      label: "Trial balance",
      passed: true,
      summary: "Debits 48,210.00 = Credits 48,210.00 USD",
      count: 14,
      issues: [],
    },
    {
      id: "closed_periods",
      label: "Closed periods",
      passed: true,
      summary: "3 closed periods verified; checkpoint hashes match",
      count: 3,
      issues: [],
    },
    {
      id: "inventory",
      label: "Inventory & reservations",
      passed: true,
      summary: "12 positions reconciled to GL; reserved <= on hand",
      count: 12,
      issues: [],
    },
    {
      id: "deposits",
      label: "Customer deposits",
      passed: true,
      summary: "3 deposits replayed; 450.00 USD remaining",
      count: 3,
      issues: [],
    },
    {
      id: "subledgers",
      label: "Payables & receivables",
      passed: true,
      summary: "8 bills and 11 invoices verified without negative balances",
      count: 19,
      issues: [],
    },
  ],
};

function renderDrawer() {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(
    <QueryClientProvider client={qc}>
      <VerifyBooksDrawer
        open
        onClose={() => {}}
        tenant="cedar"
        company="US01"
        companyName="Cedar Ridge Fabrication"
      />
    </QueryClientProvider>,
  );
}

describe("VerifyBooksDrawer", () => {
  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("renders every live check, closed periods, and SHA-256 audit digest", async () => {
    const spy = vi.spyOn(bomcadApi, "verifyWorkspace").mockResolvedValue(PASSING_REPORT);
    renderDrawer();

    await waitFor(() => {
      expect(screen.getByTestId("verify-books-verdict")).toHaveTextContent(
        "Every balance and period ties out",
      );
    });
    expect(spy).toHaveBeenCalledWith("cedar", { company: "US01" });
    expect(screen.getByTestId("verify-check-journals")).toHaveTextContent("42 entries balanced");
    expect(screen.getByTestId("verify-check-inventory")).toHaveTextContent("reserved <= on hand");
    expect(screen.getByTestId("verify-books-digest")).toHaveTextContent(
      PASSING_REPORT.audit_digest_sha256,
    );

    fireEvent.click(screen.getByTestId("verify-books-rerun-btn"));
    await waitFor(() => {
      expect(spy).toHaveBeenCalledTimes(2);
    });
  });

  it("surfaces concrete issue details when a check fails", async () => {
    const failed: WorkspaceVerificationReport = {
      ...PASSING_REPORT,
      passed: false,
      checks: [
        {
          id: "closed_periods",
          label: "Closed periods",
          passed: false,
          summary: "1 checkpoint hash mismatch",
          count: 1,
          issues: ["Checkpoint 2026-03 state_hash mismatch"],
        },
      ],
    };
    vi.spyOn(bomcadApi, "verifyWorkspace").mockResolvedValue(failed);
    renderDrawer();

    await waitFor(() => {
      expect(screen.getByTestId("verify-books-verdict")).toHaveTextContent(
        "One or more checks found an issue",
      );
    });
    expect(screen.getByText("Checkpoint 2026-03 state_hash mismatch")).toBeInTheDocument();
  });
});
