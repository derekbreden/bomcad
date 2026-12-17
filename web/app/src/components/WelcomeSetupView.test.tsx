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

  it("opens the new Books estimate for the company created from Estimate and bill a job", async () => {
    window.history.replaceState({}, "", "/");
    const requests: CapturedRequest[] = [];
    serve({ auth_mode: "local_single_owner" }, requests);
    renderWelcome("onboarding");
    fireEvent.click(screen.getByRole("button", { name: "Estimate and bill a job" }));
    expect(screen.getByLabelText("Open in")).toHaveValue("estimate-billing");
    expect(screen.getByLabelText("Business type")).toHaveValue("local_service");
    fireEvent.change(screen.getByLabelText("Company name"), { target: { value: "Fernridge Electric" } });
    fireEvent.click(screen.getByRole("button", { name: "Create company" }));
    await waitFor(() => expect(window.location.hash).toBe("#books/money-in"));
    expect(requests.find(r => r.path === "/api/tenants" && r.method === "POST")?.body).toMatchObject({
      legal_name: "Fernridge Electric",
      business_profile: "local_service",
    });
    expect(sessionStorage.getItem("bomcad.books.moneyInTab")).toBe("invoices");
    expect(sessionStorage.getItem("bomcad.books.newEstimate")).toBe("1");
  });

  it("opens Quotes for a shop that makes things, beside the service estimate", async () => {
    window.history.replaceState({}, "", "/");
    const requests: CapturedRequest[] = [];
    serve({ auth_mode: "local_single_owner" }, requests);
    renderWelcome("onboarding");
    expect(screen.getByRole("button", { name: "Estimate and bill a job" })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Price a quote" }));
    expect(screen.getByLabelText("Open in")).toHaveValue("quotes");
    fireEvent.change(screen.getByLabelText("Company name"), { target: { value: "Hollis Machine Works" } });
    fireEvent.change(screen.getByLabelText("Business type"), { target: { value: "cnc_job_shop" } });
    fireEvent.click(screen.getByRole("button", { name: "Create company" }));
    await waitFor(() => expect(window.location.hash).toBe("#operations/quotes"));
    expect(requests.find(r => r.path === "/api/tenants" && r.method === "POST")?.body).toMatchObject({
      legal_name: "Hollis Machine Works", business_profile: "cnc_job_shop",
    });
  });

  it("continues the invited owner's saved estimate after creating a company", async () => {
    window.history.replaceState({}, "", "/?route=books%2Fmoney-in%3Ftab%3Dinvoices&studio=books&start=estimate-billing&handoff=copy");
    const requests: CapturedRequest[] = [];
    serve({ hosted: true, auth_mode: "multi_user" }, requests);
    renderWelcome("onboarding");
    fireEvent.change(await screen.findByLabelText("Company name"), { target: { value: "Fernridge Electric" } });
    fireEvent.click(screen.getByRole("button", { name: "Create company" }));
    await waitFor(() => expect(window.location.hash).toBe("#books/money-in"));
    expect(requests.find(r => r.path === "/api/tenants" && r.method === "POST")?.body).toMatchObject({
      legal_name: "Fernridge Electric", business_profile: "local_service",
    });
    expect(sessionStorage.getItem("bomcad.books.moneyInTab")).toBe("invoices");
    expect(sessionStorage.getItem("bomcad.books.newEstimate")).toBeNull();
    expect(new URLSearchParams(window.location.search).get("handoff")).toBe("copy");
    window.history.replaceState({}, "", "/");
  });

  it("opens local invoices with the company name and the usual company defaults", async () => {
    window.history.replaceState({}, "", "/");
    const requests: CapturedRequest[] = [];
    serve({ auth_mode: "local_single_owner", loopback_enabled: true }, requests);
    renderWelcome("onboarding");

    fireEvent.click(screen.getByRole("button", { name: "Open invoices" }));
    const open = await screen.findByRole("button", { name: "Continue to invoices" });
    expect(open).toBeDisabled();
    expect(screen.queryByLabelText("Open in")).not.toBeInTheDocument();
    expect(screen.queryByLabelText("Business type")).not.toBeInTheDocument();
    fireEvent.change(screen.getByLabelText("Company name"), { target: { value: "Fernridge Electric" } });
    fireEvent.click(open);

    await waitFor(() => expect(window.location.hash).toBe("#books/money-in"));
    expect(requests.find(r => r.path === "/api/tenants" && r.method === "POST")?.body).toEqual({
      slug: "fernridge-electric",
      legal_name: "Fernridge Electric",
      company_code: "US01",
      business_profile: "smb_general",
      currency: "USD",
      fiscal_year_start_month: 1,
      country_iso2: "US",
    });
    expect(sessionStorage.getItem("bomcad.books.moneyInTab")).toBe("invoices");
    expect(sessionStorage.getItem("bomcad.books.newEstimate")).toBeNull();
  });

  it("can open company setup or go Back from local invoices and keep a selected business type", async () => {
    serve({ auth_mode: "local_single_owner", loopback_enabled: true }, []);
    renderWelcome("onboarding");

    fireEvent.click(screen.getByRole("button", { name: "Open invoices" }));
    const companySetup = await screen.findByRole("button", { name: "Company setup" });
    fireEvent.change(screen.getByLabelText("Company name"), { target: { value: "Fernridge Electric" } });
    fireEvent.click(companySetup);
    expect(screen.getByLabelText("Company name")).toHaveValue("Fernridge Electric");
    expect(screen.getByLabelText("Open in")).toHaveValue("billing");
    expect(screen.getByLabelText("Open in")).toHaveFocus();
    expect(screen.getByLabelText("Business type")).toHaveValue("smb_general");

    fireEvent.click(screen.getByRole("button", { name: "Back" }));
    expect(screen.getByRole("button", { name: "Estimate and bill a job" })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Set up a company" }));
    expect(screen.getByLabelText("Company name")).toHaveFocus();
    fireEvent.change(screen.getByLabelText("Business type"), { target: { value: "local_service" } });
    fireEvent.click(screen.getByRole("button", { name: "Back" }));
    fireEvent.click(screen.getByRole("button", { name: "Open invoices" }));
    expect(screen.getByLabelText("Open in")).toHaveValue("billing");
    expect(screen.getByLabelText("Business type")).toHaveValue("local_service");
    expect(screen.getByRole("button", { name: "Create company" })).toBeEnabled();
    expect(screen.queryByRole("button", { name: "Continue to invoices" })).not.toBeInTheDocument();
  });

  it.each([
    { connection: "with an unknown server mode", status: {}, location: "Each company is kept in its own file on this computer." },
    { connection: "on a team server", status: { auth_mode: "multi_user" }, location: "Each company is kept on this server." },
    { connection: "with loopback disabled", status: { auth_mode: "local_single_owner", loopback_enabled: false },
      location: "Each company is kept on this server." },
  ])("offers full invoice setup $connection", async ({ status, location }) => {
    const requests: CapturedRequest[] = [];
    serve(status, requests);
    renderWelcome("onboarding");

    await waitFor(() => expect(requests.some(r => r.path === "/api/status")).toBe(true));
    await screen.findByText(location);
    fireEvent.click(screen.getByRole("button", { name: "Open invoices" }));
    expect(screen.getByLabelText("Open in")).toHaveValue("billing");
    expect(screen.getByLabelText("Business type")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Create company" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Company setup" })).not.toBeInTheDocument();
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

  it.each([
    { studio: "sales", start: "quotes", label: "Quotes" },
    { studio: "books", start: "billing", label: "Service invoices" },
  ])("keeps hosted $label setup separate from its public trial", async ({ studio, start, label }) => {
    window.history.replaceState({}, "", `/?studio=${studio}&start=${start}`);
    const requests: CapturedRequest[] = [];
    serve({ auth_mode: "multi_user", hosted: true }, requests);
    renderWelcome("onboarding");
    const link = await screen.findByRole("link", { name: new RegExp(`^Try ${label}`) });
    expect(link).toHaveAttribute("href", `https://bomcad.com/try/?studio=${studio}&start=${start}`);
    expect(link).toHaveAttribute("referrerpolicy", "no-referrer");
    expect(screen.getByLabelText("Open in")).toHaveValue(start);
    expect(screen.getByLabelText("Business type")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Create company" })).toBeInTheDocument();
    expect(requests.some(r => r.path.endsWith("seed-sample"))).toBe(false);
    window.history.replaceState({}, "", "/");
  });
});
