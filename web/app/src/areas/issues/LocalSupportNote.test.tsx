import { fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it } from "vitest";
import { LocalSupportNote } from "./LocalSupportNote";

const willow = {
  ticket: "PORT-184",
  original: "https://linear.example/issue/PORT-184",
  previous: "Willow Court confirmed the first print showed all three address lines.",
  reply: "Portal 4.8 dropped the unit from the paper invoice again.",
  decision: "Reopen",
  next: "Reproduce the front-desk print and compare it with the preview.",
};

function seed(note: typeof willow) {
  const key = "bomcad:support-follow-up:" + JSON.stringify([note.ticket, note.original]);
  localStorage.setItem(key, JSON.stringify(note));
  return key;
}

beforeEach(() => {
  const prototype = HTMLElement.prototype;
  const previous = Object.getOwnPropertyDescriptor(prototype, "scrollIntoView");
  Object.defineProperty(prototype, "scrollIntoView", { configurable: true, value: () => {} });
  return () => {
    if (previous) Object.defineProperty(prototype, "scrollIntoView", previous);
    else Reflect.deleteProperty(prototype, "scrollIntoView");
  };
});
afterEach(() => localStorage.clear());

it.each([
  ["https://linear.example/issue/PORT-184", "PORT-184"],
  ["https://tracker.example/PORT-184/links/PORT-271", ""],
  ["https://tracker.example/requests/927", ""],
])("starts from a ticket URL and leaves its reference editable for %s", (url, expectedReference) => {
  render(<LocalSupportNote />);
  fireEvent.change(screen.getByLabelText("Ticket link"), { target: { value: url } });
  fireEvent.click(screen.getByRole("button", { name: "Write the follow-up" }));

  expect(screen.getByLabelText("Original ticket link")).toHaveValue(url);
  const reference = screen.getByLabelText("Ticket reference");
  expect(reference).toHaveValue(expectedReference);
  fireEvent.change(reference, { target: { value: "Willow Court" } });
  expect(reference).toHaveValue("Willow Court");
  expect(screen.getByLabelText("New customer reply")).toHaveValue("");
  expect(localStorage.length).toBe(0);
});

it("starts a blank note without a ticket URL", () => {
  render(<LocalSupportNote />);
  fireEvent.click(screen.getByRole("button", { name: "Start without a link" }));
  expect(screen.getByLabelText("Ticket reference")).toHaveValue("");
  expect(screen.getByLabelText("Original ticket link")).toHaveValue("");
});

it("shows an older saved note before the editor and opens its original ticket", () => {
  seed(willow);
  render(<LocalSupportNote />);

  const saved = within(screen.getByRole("region", { name: "Saved on this device" }));
  expect(saved.getByText(willow.ticket)).toBeVisible();
  expect(saved.getByText(willow.reply)).toBeVisible();
  expect(saved.getByText(willow.decision)).toBeVisible();
  expect(saved.getByRole("link", { name: /Open original ticket/ })).toHaveAttribute("href", willow.original);
  expect(screen.queryByLabelText("Ticket reference")).toBeNull();

  fireEvent.click(saved.getByRole("button", { name: "Open PORT-184 note" }));
  expect(screen.getByLabelText("Previous check")).toHaveValue(willow.previous);
  expect(screen.getByLabelText("New customer reply")).toHaveValue(willow.reply);
  const nextStep = screen.getByLabelText("Next step");
  expect(nextStep).toHaveValue(willow.next);
  expect(nextStep).toHaveAttribute("rows", "4");
  expect(nextStep).toHaveAttribute("maxlength", "500");
  expect(screen.getByRole("combobox")).toHaveValue(willow.decision);
});

it("starts the next case from its own link and keeps both notes separate", () => {
  const key = seed(willow);
  render(<LocalSupportNote />);
  fireEvent.click(screen.getByRole("button", { name: "Write a new note" }));
  expect(screen.getByLabelText("Ticket link")).toHaveValue("");
  const source = "https://linear.example/issue/PORT-271";
  fireEvent.change(screen.getByLabelText("Ticket link"), { target: { value: source } });
  fireEvent.click(screen.getByRole("button", { name: "Write the follow-up" }));
  expect(screen.getByLabelText("Ticket reference")).toHaveValue("PORT-271");
  expect(screen.getByLabelText("Original ticket link")).toHaveValue(source);
  expect(screen.getByLabelText("New customer reply")).toHaveValue("");
  expect(screen.getByRole("combobox")).toHaveValue("");

  fireEvent.change(screen.getByLabelText("New customer reply"), { target: { value: "Cedar Market’s totals printed on page two." } });
  fireEvent.change(screen.getByRole("combobox"), { target: { value: "Check further" } });
  fireEvent.click(screen.getByRole("button", { name: "Save note on this device" }));

  expect(screen.getByRole("region", { name: "Saved follow-up" })).toHaveTextContent("PORT-271 follow-up");
  fireEvent.click(screen.getByRole("button", { name: "Back to saved notes" }));
  const saved = within(screen.getByRole("region", { name: "Saved on this device" }));
  expect(saved.getByText("PORT-271")).toBeVisible();
  expect(saved.getByText("Check further")).toBeVisible();
  expect(saved.getByText("PORT-184")).toBeVisible();
  expect(saved.getAllByRole("link", { name: /Open original ticket/ }).map(link => link.getAttribute("href")))
    .toEqual([willow.original, source]);
  expect(localStorage.getItem(key)).toBe(JSON.stringify(willow));
});

it("distinguishes two saved notes with the same ticket number and different sources", () => {
  const other = {...willow, original: "https://support.example/tickets/PORT-184", reply: "The other customer received the corrected copy."};
  seed(willow);
  seed(other);
  render(<LocalSupportNote />);

  const rows = screen.getAllByRole("listitem");
  expect(rows).toHaveLength(2);
  const otherRow = within(rows.find(row => row.textContent?.includes(other.original))!);
  expect(otherRow.getByRole("link", { name: /Open original ticket/ })).toHaveAttribute("href", other.original);
  fireEvent.click(otherRow.getByRole("button", { name: "Open PORT-184 note" }));
  expect(screen.getByLabelText("New customer reply")).toHaveValue(other.reply);
});
