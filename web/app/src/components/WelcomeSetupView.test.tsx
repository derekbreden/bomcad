import { useEffect } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { AppStateProvider, useAppState } from "../state/AppStateContext";
import { WelcomeSetupView } from "./WelcomeSetupView";
import { jsonResp, makeTenant, type CapturedRequest } from "../test/liveView";

function serve(status: Record<string, unknown>, requests: CapturedRequest[]) {
  vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
    const url = new URL(String(input), "http://localhost");
    const body = typeof init?.body === "string" && init.body.length > 0 ? JSON.parse(init.body) : undefined;
    const method = init?.method ?? "GET";
    requests.push({ method, path: url.pathname, search: url.search, body });
    if (url.pathname === "/api/status") return jsonResp({ ok: true, data: { status: "ok", ...status } });
    if (url.pathname === "/api/tenants" && method === "POST") {
      return jsonResp({
        ok: true,
        data: { slug: body.slug, coa_accounts_seeded: 42, health: makeTenant(body.slug, body.business_profile) },
      });
    }
    if (url.pathname === "/api/tenants/seed-sample") {
      return jsonResp({ ok: true, data: { slug: "cedar-ridge-orchard", health: makeTenant("cedar-ridge-orchard", "ag_farm") } });
    }
    if (url.pathname === "/api/tenants") return jsonResp({ ok: true, data: { tenants: [] } });
    if (url.pathname === "/api/auth/me") {
      return jsonResp({ ok: true, data: { email: "ana@prairiefab.test", display_name: "Ana Ortiz" } });
    }
    return jsonResp({ ok: true, data: {} });
  });
}

function Harness({ mode, firstPerson }: { mode: "auth" | "onboarding"; firstPerson: boolean }) {
  const { setNeedsSetup } = useAppState();
  useEffect(() => {
    setNeedsSetup(firstPerson);
  }, [firstPerson, setNeedsSetup]);
  return <WelcomeSetupView mode={mode} />;
}

function renderWelcome(mode: "auth" | "onboarding", firstPerson = false) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(
    <QueryClientProvider client={client}>
      <AppStateProvider>
        <Harness mode={mode} firstPerson={firstPerson} />
      </AppStateProvider>
    </QueryClientProvider>,
  );
}

afterEach(() => {
  sessionStorage.removeItem("bomcad.books.moneyInTab");
  sessionStorage.removeItem("bomcad.books.newEstimate");
  vi.restoreAllMocks();
});

describe("first run", () => {
  it("asks a team server's first person only for the administrator account", async () => {
    const requests: CapturedRequest[] = [];
    serve({ auth_mode: "multi_user", loopback_enabled: false, needs_setup: true }, requests);
    renderWelcome("auth", true);

    expect(await screen.findByRole("heading", { name: "Create the administrator account" })).toBeInTheDocument();
    expect(screen.queryByText(/New here/i)).not.toBeInTheDocument();
    expect(screen.queryByTestId("welcome-token-disclosure")).not.toBeInTheDocument();
    expect(document.body.textContent).not.toMatch(/on your computer/i);

    fireEvent.change(screen.getByLabelText("Your name"), { target: { value: "Ana Ortiz" } });
    fireEvent.change(screen.getByLabelText("Email"), { target: { value: "ana@prairiefab.test" } });
    fireEvent.change(screen.getByLabelText("Password"), { target: { value: "correct horse" } });
    fireEvent.click(screen.getByRole("button", { name: "Create account" }));
    await waitFor(() => {
      const registration = requests.findIndex((r) => r.path === "/api/auth/register" && r.method === "POST");
      expect(registration).toBeGreaterThanOrEqual(0);
      const session = requests.slice(registration + 1).map((r) => r.path);
      expect(session).toContain("/api/auth/me");
      expect(session).toContain("/api/tenants");
    });
    expect(requests.some((r) => r.path === "/api/auth/login")).toBe(false);
    expect(requests.find((r) => r.path === "/api/auth/register")?.body).toMatchObject({
      email: "ana@prairiefab.test",
      display_name: "Ana Ortiz",
    });
  });

  it("signs in by default once the server has people, with account creation and tokens one step away", async () => {
    serve({ auth_mode: "multi_user", loopback_enabled: false, needs_setup: false }, []);
    renderWelcome("auth");

    expect(await screen.findByRole("heading", { name: "Sign in to Bomcad" })).toBeInTheDocument();
    expect(screen.queryByLabelText("Your name")).not.toBeInTheDocument();
    expect(screen.getByTestId("welcome-token-disclosure")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "New here? Create an account" }));
    expect(screen.getByRole("heading", { name: "Create an account" })).toBeInTheDocument();
    expect(screen.getByLabelText("Your name")).toBeInTheDocument();
  });

  it("keeps the first task through company setup", async () => {
    const requests: CapturedRequest[] = [];
    serve({ auth_mode: "local_single_owner" }, requests);
    renderWelcome("onboarding");

    expect(screen.getByRole("heading", { name: "Start with your own records" })).toBeInTheDocument();
    expect(screen.queryByLabelText("Company name")).not.toBeInTheDocument();
    expect(screen.queryByTestId("seed-sample-ag_farm")).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Open the checkbook" }));
    fireEvent.change(screen.getByLabelText("Company name"), { target: { value: "Prairie Farm" } });
    fireEvent.change(screen.getByLabelText("Business type"), { target: { value: "ag_farm" } });
    expect(screen.getByLabelText("Open in")).toHaveValue("books");
    fireEvent.click(screen.getByRole("button", { name: "Create company" }));

    await waitFor(() => {
      expect(requests.some((r) => r.path === "/api/tenants" && r.method === "POST")).toBe(true);
    });
    const companyIndex = requests.findIndex(r => r.path === "/api/tenants" && r.method === "POST");
    expect(requests.slice(companyIndex + 1).some(r => r.path === "/api/auth/me")).toBe(true);
    expect(requests[companyIndex].body).toMatchObject({
      slug: "prairie-farm",
      legal_name: "Prairie Farm",
      business_profile: "ag_farm",
    });
  });

  it("opens a sample company from the second choice and can step back", async () => {
    const requests: CapturedRequest[] = [];
    serve({ auth_mode: "local_single_owner" }, requests);
    renderWelcome("onboarding");

    fireEvent.click(screen.getByTestId("onboarding-choice-sample"));
    fireEvent.click(screen.getByText("Browse sample companies"));
    expect(screen.getAllByRole("button", { name: /Cedar Ridge Orchard|Sunpulse|Redstone|Sparkline|Midwest/ })).toHaveLength(5);
    fireEvent.click(screen.getByTestId("onboarding-back"));
    expect(screen.getByTestId("onboarding-choice-own")).toBeInTheDocument();

    fireEvent.click(screen.getByTestId("onboarding-choice-sample"));
    fireEvent.click(screen.getByText("Browse sample companies"));
    fireEvent.click(screen.getByTestId("seed-sample-ag_farm"));
    await waitFor(() => {
      expect(requests.find((r) => r.path === "/api/tenants/seed-sample")?.body).toMatchObject({ sample: "ag_farm" });
    });
  });

  it("starts a service estimate from the first screen and opens Quotes for the new company", async () => {
    const requests: CapturedRequest[] = [];
    serve({ auth_mode: "local_single_owner" }, requests);
    renderWelcome("onboarding");
    fireEvent.click(screen.getByRole("button", { name: "Track an estimate" }));
    expect(screen.getByLabelText("Open in")).toHaveValue("service-estimates");
    expect(screen.getByLabelText("Business type")).toHaveValue("local_service");
    fireEvent.change(screen.getByLabelText("Company name"), { target: { value: "Fernridge Electric" } });
    fireEvent.click(screen.getByRole("button", { name: "Create company" }));
    await waitFor(() => expect(window.location.hash).toBe("#operations/quotes"));
    expect(requests.find(r => r.path === "/api/tenants" && r.method === "POST")?.body).toMatchObject({
      legal_name: "Fernridge Electric",
      business_profile: "local_service",
    });
  });

  it.each([
    { action: "Estimate and bill a job", start: "estimate-billing", profile: "local_service", newEstimate: "1" },
    { action: "Open invoices", start: "billing", profile: "smb_general", newEstimate: null },
  ])("uses the Books start chosen with $action", async ({ action, start, profile, newEstimate }) => {
    window.history.replaceState({}, "", "/");
    const requests: CapturedRequest[] = [];
    serve({ auth_mode: "local_single_owner" }, requests);
    renderWelcome("onboarding");
    fireEvent.click(screen.getByRole("button", { name: action }));
    expect(screen.getByLabelText("Open in")).toHaveValue(start);
    expect(screen.getByLabelText("Business type")).toHaveValue(profile);
    fireEvent.change(screen.getByLabelText("Company name"), { target: { value: "Fernridge Electric" } });
    fireEvent.click(screen.getByRole("button", { name: "Create company" }));
    await waitFor(() => expect(window.location.hash).toBe("#books/money-in"));
    expect(requests.find(r => r.path === "/api/tenants" && r.method === "POST")?.body).toMatchObject({
      legal_name: "Fernridge Electric",
      business_profile: profile,
    });
    expect(sessionStorage.getItem("bomcad.books.moneyInTab")).toBe("invoices");
    expect(sessionStorage.getItem("bomcad.books.newEstimate")).toBe(newEstimate);
  });

  it("opens the checkbook directly from the sample tasks", async () => {
    const requests: CapturedRequest[] = [];
    serve({ auth_mode: "local_single_owner" }, requests);
    renderWelcome("onboarding");
    fireEvent.click(screen.getByTestId("onboarding-choice-sample"));
    expect(screen.getAllByTestId(/^open-studio-/)).toHaveLength(5);
    fireEvent.click(screen.getByTestId("open-studio-books"));
    await waitFor(() => expect(window.location.hash).toBe("#books/banking"));
    expect(requests.find(r => r.path.endsWith("seed-sample"))?.body).toMatchObject({ sample: "ag_farm" });
  });

  it("keeps the hosted invitation separate from a public trial of the same studio", async () => {
    window.history.replaceState({}, "", "/?studio=sales&start=quotes");
    const requests: CapturedRequest[] = [];
    serve({ auth_mode: "multi_user", hosted: true }, requests);
    renderWelcome("onboarding");
    const link = await screen.findByRole("link", { name: /Try Quotes/ });
    expect(link).toHaveAttribute("href", "https://bomcad.com/try/?studio=sales&start=quotes");
    expect(link).toHaveAttribute("referrerpolicy", "no-referrer");
    expect(screen.getByLabelText("Open in")).toHaveValue("quotes");
    expect(requests.some(r => r.path.endsWith("seed-sample"))).toBe(false);
    window.history.replaceState({}, "", "/");
  });
});
