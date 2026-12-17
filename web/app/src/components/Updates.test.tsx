import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { afterEach, expect, it, vi } from "vitest";
import * as client from "../api/client";
import { listQueuedMutations } from "../offline/queue";
import { version } from "../../package.json";
import { WriteToDerek, supportAddress, supportDraft } from "./WriteToDerek";
import { Updates } from "./Updates";

vi.mock("../offline/queue", () => ({ listQueuedMutations: vi.fn() }));
afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

it("only includes a screen and version in a message on request", () => {
  const draft = supportDraft("  Ship & print?\nThanks!  ");
  const link = new URL(draft.href);
  expect(link.pathname).toBe(supportAddress);
  expect([...link.searchParams]).toEqual([["subject", "Bomcad"], ["body", "Ship & print?\nThanks!"]]);
  expect(supportDraft(draft.body, "Orders").subject).toBe(`Bomcad · Orders · ${version}`);
});

it("keeps the studio and screen optional and out of the message body", async () => {
  const writeText = vi.fn().mockResolvedValue(undefined);
  const prior = Object.getOwnPropertyDescriptor(navigator, "clipboard");
  Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText } });
  try {
    render(<WriteToDerek destination="ops.sales" />);
    fireEvent.change(screen.getByLabelText("What were you trying to do?"), { target: { value: "Split a line" } });
    fireEvent.click(screen.getByText("Copy message"));
    expect(writeText).toHaveBeenLastCalledWith("Bomcad\n\nSplit a line");
    fireEvent.click(screen.getByLabelText(/Include Sales \/ Sales orders and version/));
    fireEvent.click(screen.getByText("Copy message"));
    expect(writeText).toHaveBeenLastCalledWith(`Bomcad · Sales / Sales orders · ${version}\n\nSplit a line`);
    await screen.findByText(/Copied/);
  } finally {
    if (prior) Object.defineProperty(navigator, "clipboard", prior);
    else Reflect.deleteProperty(navigator, "clipboard");
  }
});

it("lets a visitor draft a short response without including the tool, URL or work", async () => {
  const writeText = vi.fn().mockResolvedValue(undefined);
  const previous = Object.getOwnPropertyDescriptor(navigator, "clipboard");
  Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText } });
  try {
    render(<WriteToDerek tool="Electrical estimate" />);
    expect(screen.getByText("Open email")).toBeDisabled();
    fireEvent.click(screen.getByText("I got stuck"));
    fireEvent.click(screen.getByText("Copy message"));
    expect(writeText).toHaveBeenLastCalledWith("Bomcad\n\nI got stuck");
    fireEvent.change(screen.getByLabelText("Add a note (optional)"), { target: { value: "Split the bill?" } });
    fireEvent.click(screen.getByLabelText(/Include Electrical estimate/));
    fireEvent.click(screen.getByText("Copy message"));
    expect(writeText).toHaveBeenLastCalledWith(`Bomcad · Electrical estimate · ${version}\n\nI got stuck\n\nSplit the bill?`);
    await screen.findByText(/Copied/);
  } finally {
    if (previous) Object.defineProperty(navigator, "clipboard", previous);
    else Reflect.deleteProperty(navigator, "clipboard");
  }
});

it("only checks on demand, waits for sync and asks before installing the selected version", async () => {
  vi.spyOn(client, "isTauriRuntime").mockReturnValue(true);
  const invoke = vi.spyOn(client, "tauriInvoke").mockResolvedValue("20.0.0");
  const confirm = vi.spyOn(window, "confirm").mockReturnValueOnce(false).mockReturnValueOnce(true);
  vi.mocked(listQueuedMutations).mockResolvedValue([]);
  const view = (busy: boolean) => <QueryClientProvider client={query}><Updates busy={busy} /></QueryClientProvider>;
  const query = new QueryClient();
  const { rerender } = render(view(true));
  expect(invoke).not.toHaveBeenCalled();
  fireEvent.click(screen.getByText("Check for updates"));
  fireEvent.click(await screen.findByText("Install 20.0.0"));
  expect((await screen.findByRole("status")).textContent).toContain("waiting changes");
  expect(confirm).not.toHaveBeenCalled();
  rerender(view(false));
  fireEvent.click(screen.getByText("Install 20.0.0"));
  await waitFor(() => expect(confirm).toHaveBeenCalledOnce());
  expect(invoke).toHaveBeenCalledTimes(1);
  fireEvent.click(screen.getByText("Install 20.0.0"));
  await waitFor(() => expect(invoke).toHaveBeenLastCalledWith("install_update", {version: "20.0.0"}));
});

it("offers a refresh when a hosted company has a newer build", () => {
  vi.spyOn(client, "isTauriRuntime").mockReturnValue(false);
  const query = new QueryClient();
  query.setQueryData(["server-status"], {hosted: true, version: "20.0.0"});
  render(<QueryClientProvider client={query}><Updates busy={false} /></QueryClientProvider>);
  expect(screen.getByText("Refresh for 20.0.0")).toBeTruthy();
});
