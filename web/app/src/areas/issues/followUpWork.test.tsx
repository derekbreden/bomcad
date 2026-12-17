import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeAll, beforeEach, expect, it, vi } from "vitest";
import { workLink } from "../../kept/link";
import { readWorkInput } from "../../kept/open";
import { sheetPdf } from "../../kept/sheet";
import { keptWorkOf } from "../../kept/store";
import { newWork, reviseWork } from "../../kept/work";
import { FrameContext } from "../../receive/frame";
import { FollowUpReceiver } from "./FollowUpReceiver";
import { blankFollowUp, followUps, followUpSheet, type FollowUp } from "./followUpWork";
import { LocalSupportNote } from "./LocalSupportNote";

const navigate = vi.fn();
vi.mock("../../state/AppStateContext", () => ({ useAppState: () => ({ navigate }) }));

beforeAll(async () => {
  const worker = "pdfjs-dist/legacy/build/pdf.worker.mjs";
  Object.assign(globalThis, { pdfjsWorker: await import(/* @vite-ignore */ worker) });
});

beforeEach(async () => {
  window.history.replaceState(null, "", "/customer-support/");
  await new Promise<void>(resolve => {
    const request = indexedDB.deleteDatabase("bomcad-kept");
    request.onsuccess = request.onerror = request.onblocked = () => resolve();
  });
});

const note: FollowUp = {
  ...blankFollowUp(), ticket: "SUP-12", original: "https://help.example.com/tickets/SUP-12",
  reply: "The invoice still cuts off the street address.", decision: "Reopen", next: "Send the fixed template Friday.",
};

function fill(label: string, value: string) {
  fireEvent.change(screen.getByLabelText(label), { target: { value } });
}

it("starts from the ticket link, keeps the note and brings it back as paper with its code", async () => {
  const first = render(<LocalSupportNote />);
  await screen.findByLabelText("Ticket link");
  fill("Ticket link", note.original);
  fireEvent.click(screen.getByRole("button", { name: "Write the follow-up" }));
  expect(await screen.findByLabelText("Ticket reference")).toHaveValue("SUP-12");
  fill("New customer reply", note.reply);
  fill("Decision", note.decision);
  fill("Next step", note.next);
  fireEvent.click(screen.getByRole("button", { name: "Save note" }));
  const paper = await screen.findByRole("article", { name: "follow-up note" });
  expect(paper).toHaveTextContent("SUP-12 follow-up");
  await waitFor(() => expect(paper.querySelector(".work-code")).not.toBeNull());
  expect(await screen.findByRole("button", { name: "Download PDF" }, { timeout: 20_000 })).toBeEnabled();
  first.unmount();

  render(<LocalSupportNote />);
  expect(await screen.findByRole("article", { name: "follow-up note" })).toHaveTextContent(note.reply);
  fireEvent.click(screen.getByRole("button", { name: "Saved notes" }));
  expect(await screen.findByRole("button", { name: /SUP-12 follow-up/ })).toBeVisible();
  expect((await keptWorkOf(followUps))[0].draft).toEqual(note);
});

it("opens a note again from its PDF and from its link", async () => {
  const saved = reviseWork(followUps, newWork(followUps, note));
  const link = await workLink(followUps, saved);
  expect(await readWorkInput(link, [followUps])).toEqual(saved);
  const pdf = await sheetPdf(followUpSheet(saved, saved.revisions[0]), followUps, saved, link);
  expect(await readWorkInput(new File([pdf], "SUP-12 - follow-up.pdf"), [followUps])).toEqual(saved);
}, 30_000);

it("reopens the closed ticket and records the customer's reply on it", async () => {
  const saved = reviseWork(followUps, newWork(followUps, note));
  const calls: { path: string; body: unknown }[] = [];
  vi.stubGlobal("fetch", vi.fn(async (url: string, options?: RequestInit) => {
    const path = String(url).split("?")[0];
    calls.push({ path, body: options?.body ? JSON.parse(String(options.body)) : undefined });
    const issue = { key: "SUP-12", project_key: "SUP", version: 3, status: "closed", status_category: "done",
      title: "Invoice address clipped", custom_fields: {} };
    const data = { issue, comments: [], links: [], attachments: [], children: [], activity: [],
      allowed_transitions: [{ name: "Reopen", from: ["resolved"], to: "open" }] };
    return new Response(JSON.stringify({ ok: true, data }), { headers: { "Content-Type": "application/json" } });
  }));
  const finish = vi.fn();
  render(<QueryClientProvider client={new QueryClient()}>
    <FrameContext.Provider value={{ title: "Bring in a follow-up note", subtitle: "Marigold", close: vi.fn(), chooser: null }}>
      <FollowUpReceiver work={saved} files={[]} tenant="shop" company={{ code: "WEST", name: "Marigold", currency: "USD" }} finish={finish} />
    </FrameContext.Provider>
  </QueryClientProvider>);
  expect(await screen.findByText(/Invoice address clipped/)).toBeVisible();
  fireEvent.click(screen.getByRole("button", { name: "Reopen and record" }));
  await waitFor(() => expect(finish).toHaveBeenCalled());
  const posts = calls.filter(call => call.body !== undefined).map(call => call.path.split("/").pop());
  expect(posts).toEqual(["transition", "contacts"]);
  expect(calls.find(call => call.path.endsWith("/SUP-12/transition"))?.body).toMatchObject({ action: "Reopen", comment: note.reply });
  expect(calls.find(call => call.path.endsWith("/SUP-12/contacts"))?.body).toMatchObject({
    action: "reply", note: expect.stringContaining(note.reply),
  });
  expect(navigate).toHaveBeenCalledWith("work.issues");
});

it.each([
  ["https://linear.example/issue/PORT-184", "PORT-184"],
  ["https://tracker.example/PORT-184/links/PORT-271", ""],
  ["https://tracker.example/requests/927", ""],
])("starts from a ticket URL and leaves its reference editable for %s", async (url, reference) => {
  render(<LocalSupportNote />);
  await screen.findByLabelText("Ticket link");
  fill("Ticket link", url);
  fireEvent.click(screen.getByRole("button", { name: "Write the follow-up" }));
  expect(await screen.findByLabelText("Original ticket link")).toHaveValue(url);
  expect(screen.getByLabelText("Ticket reference")).toHaveValue(reference);
  expect(screen.getByLabelText("New customer reply")).toHaveValue("");
});

it("starts the next case as a note of its own and keeps both, even for the same ticket number", async () => {
  render(<LocalSupportNote />);
  fireEvent.click(await screen.findByRole("button", { name: "Start without a link" }));
  fill("Ticket reference", "PORT-184");
  fill("New customer reply", "Portal 4.8 dropped the unit from the paper invoice again.");
  fill("Decision", "Reopen");
  fireEvent.click(screen.getByRole("button", { name: "Save note" }));
  await screen.findByRole("article", { name: "follow-up note" });
  fireEvent.click(screen.getByRole("button", { name: /New note/ }));
  await screen.findByLabelText("Ticket link");
  fill("Ticket link", "https://support.example/tickets/PORT-184");
  fireEvent.click(screen.getByRole("button", { name: "Write the follow-up" }));
  await screen.findByLabelText("New customer reply");
  fill("New customer reply", "The other customer received the corrected copy.");
  fill("Decision", "Keep closed");
  fireEvent.click(screen.getByRole("button", { name: "Save note" }));
  await screen.findByRole("article", { name: "follow-up note" });
  await waitFor(async () => expect((await keptWorkOf(followUps)).map(kept => kept.draft.decision).sort()).toEqual(["Keep closed", "Reopen"]));
  fireEvent.click(screen.getByRole("button", { name: "Saved notes" }));
  expect(await screen.findAllByRole("button", { name: /PORT-184 follow-up/ })).toHaveLength(2);
});
