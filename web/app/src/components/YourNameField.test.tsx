import { useEffect } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { AppStateProvider, useAppState } from "../state/AppStateContext";
import { YourNameField } from "./YourNameField";
import { jsonResp, type CapturedRequest } from "../test/liveView";

function SignedIn({ name }: { name: string }) {
  const { hydrateAuthSession, authUser } = useAppState();
  useEffect(() => {
    hydrateAuthSession({ user_id: "local-owner", email: "local-owner@localhost.local", display_name: name, is_local_owner: true });
  }, [hydrateAuthSession, name]);
  return (
    <>
      <YourNameField />
      <output data-testid="shown-name">{authUser?.display_name}</output>
    </>
  );
}

afterEach(() => {
  vi.restoreAllMocks();
});

describe("your name", () => {
  it("saves the name a person types and shows it everywhere their name appears", async () => {
    const requests: CapturedRequest[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = new URL(String(input), "http://localhost");
      const body = typeof init?.body === "string" ? JSON.parse(init.body) : undefined;
      requests.push({ method: init?.method ?? "GET", path: url.pathname, search: url.search, body });
      if (url.pathname === "/api/auth/me" && init?.method === "PATCH") {
        return jsonResp({
          ok: true,
          data: { user_id: "local-owner", email: "local-owner@localhost.local", display_name: body.display_name, is_local_owner: true },
        });
      }
      return jsonResp({ ok: true, data: {} });
    });
    render(
      <QueryClientProvider client={new QueryClient()}>
        <AppStateProvider>
          <SignedIn name="" />
        </AppStateProvider>
      </QueryClientProvider>,
    );

    const save = screen.getByRole("button", { name: "Save" });
    expect(save).toBeDisabled();
    fireEvent.change(screen.getByLabelText("Your name"), { target: { value: "  Dana Whitfield " } });
    fireEvent.click(save);
    await waitFor(() => {
      expect(screen.getByTestId("shown-name")).toHaveTextContent("Dana Whitfield");
    });
    expect(requests.find((r) => r.method === "PATCH")?.body).toEqual({ display_name: "Dana Whitfield" });
  });
});
